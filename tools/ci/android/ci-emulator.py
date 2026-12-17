#!/usr/bin/env python3
"""Start a fresh CI emulator using the hosted runner's installed Android tools."""

import argparse
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import uuid

from adb import stop

PORT = 5554
SERIAL = f"emulator-{PORT}"
BOOT_TIMEOUT = 600
SETUP_ATTEMPTS = 6
ADB_GUARD = Path(__file__).with_name("adb.py")
SMOKE = Path(__file__).resolve().parents[1] / "android-smoke.sh"


# The Pixel Tablet profile is 2560x1600 at 320 dpi, drawn in software on a 4-vCPU
# runner: its four render threads took as much CPU as the two guest cores (613 s
# against 628 s over one smoke) and left the host saturated when the emulator's
# Wi-Fi dropped under a running smoke (#1182). Half the pixels at half the
# density is the same 1280x800 dp layout for a quarter of the drawing (165 s).
# The TV profile is 1080p and keeps its own size.
PROFILE_DISPLAY = {"pixel_tablet": (1280, 800, 160)}


def avd_config(profile):
    """The lines appended to a new AVD's config.ini."""
    lines = ["hw.cpu.ncore=2", "hw.ramSize=4096M", "disk.dataPartition.size=4096M"]
    if profile in PROFILE_DISPLAY:
        width, height, density = PROFILE_DISPLAY[profile]
        lines += [f"hw.lcd.width={width}", f"hw.lcd.height={height}", f"hw.lcd.density={density}"]
    return "\n" + "\n".join(lines) + "\n"


def prepare_sdk(sdk, target, env):
    tools = sdk / "cmdline-tools/latest/bin"
    image = f"system-images;android-36;{target};x86_64"
    packages = []
    if not (sdk / f"system-images/android-36/{target}/x86_64/source.properties").is_file():
        packages.append(image)
    for package, executable in (("emulator", "emulator/emulator"), ("platform-tools", "platform-tools/adb")):
        if not os.access(sdk / executable, os.X_OK):
            packages.append(package)
    if not any(os.access(d8, os.X_OK) for d8 in sdk.glob("build-tools/*/d8")):
        packages.append("build-tools;35.0.1")
    if packages:
        print(f"Installing missing Android SDK packages: {', '.join(packages)}", flush=True)
        subprocess.run([tools / "sdkmanager", "--install", *packages],
                       env=env, input="y\n" * 64, text=True, check=True, timeout=600)
    return tools, image


def adb(*args, env, phase, timeout=15, capture=False):
    return subprocess.run([sys.executable, ADB_GUARD, "--phase", phase, "--category", args[0],
                           "--timeout", str(timeout), "--", "adb", "-s", SERIAL, *args],
                          env=env, check=True, capture_output=capture, text=True).stdout


def retryable_setup_error(error):
    # During TV boot, a settings write can exit 255 without diagnostics.
    # ADB and Android also report known transport/service failures in either stream.
    detail = f"{error.stdout or ''} {error.stderr or ''}".lower()
    return error.returncode in (124, 255) or any(message in detail for message in (
        "device offline", f"device '{SERIAL}' not found", "error: closed", "can't find service:",
    ))


def wait_for_boot(process, name, env):
    start = time.monotonic()
    deadline = start + BOOT_TIMEOUT
    failures = 0
    last_error = "no ADB command failure"

    def boot_adb(*args, timeout=5):
        nonlocal last_error
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RuntimeError(f"emulator boot timed out; {last_error}")
        try:
            return adb(*args, phase="boot", env=env, timeout=min(timeout, remaining), capture=True)
        except subprocess.CalledProcessError as error:
            last_error = (f"adb {' '.join(args)} exited {error.returncode}; "
                          f"stdout={error.stdout or ''!r}, stderr={error.stderr or ''!r}")
            raise

    while time.monotonic() < deadline:
        status = process.poll()
        if status is not None:
            raise RuntimeError(f"emulator exited before boot (status {status}); {last_error}")
        delay = 2
        try:
            owned = boot_adb("emu", "avd", "name").splitlines()
            if owned and owned[0] != name:
                raise RuntimeError("ADB serial belongs to a different AVD")
            ready = owned and boot_adb("shell", "getprop", "sys.boot_completed").strip() == "1"
        except subprocess.CalledProcessError:
            ready = False
        if ready:
            try:
                boot_adb("shell", "input", "keyevent", "82", timeout=15)
                for setting in ("window_animation_scale", "transition_animation_scale", "animator_duration_scale"):
                    boot_adb("shell", "settings", "put", "global", setting, "0.0", timeout=15)
            except subprocess.CalledProcessError as error:
                failures += 1
                print(f"Emulator setup attempt {failures}/{SETUP_ATTEMPTS}: {last_error}",
                      file=sys.stderr, flush=True)
                if failures >= SETUP_ATTEMPTS or not retryable_setup_error(error):
                    raise
                # Recheck the AVD before repeating these idempotent operations.
                delay = min(2 ** failures, 8)
            else:
                print(f"Emulator booted in {time.monotonic() - start:.1f}s", flush=True)
                return
        time.sleep(min(delay, max(0, deadline - time.monotonic())))
    raise RuntimeError(f"emulator boot timed out; {last_error}")


def read_logcat(env):
    """Read main, system, and crash logcat buffers with replacement decoding."""
    result = subprocess.run(
        [sys.executable, ADB_GUARD, "--phase", "release-launch", "--category", "logcat",
         "--timeout", "15", "--", "adb", "-s", SERIAL, "logcat", "-b", "main", "-b", "system", "-b", "crash", "-d"],
        env=env, check=False, capture_output=True, text=True, errors="replace",
    )
    return result.stdout or ""


def package_crashed(log_text, pkg):
    """Return True when logcat contains a Java or native crash or process death for pkg."""
    escaped = re.escape(pkg)
    if re.search(rf"Process {escaped}\b.*has died", log_text):
        return True
    lines = log_text.splitlines()
    for index, line in enumerate(lines):
        if "FATAL EXCEPTION" in line:
            window = "\n".join(lines[index:index + 5])
            if re.search(rf"Process:\s*{escaped}\b", window):
                return True
        if ("Fatal signal" in line or "Abort message:" in line) and re.search(rf"\b{escaped}\b", "\n".join(lines[max(0, index - 3):index + 5])):
            return True
    return False


def verify_release_launch(apk, target, env, output):
    """Install and boot the R8-minified DirectRelease APK to catch ProGuard/JNI crashes."""
    pkg = "com.hantekllc.iptvrs.validation"
    category = (
        "android.intent.category.LEANBACK_LAUNCHER"
        if target == "android-tv"
        else "android.intent.category.LAUNCHER"
    )
    print(f"Verifying R8-minified release APK launch: {apk}", flush=True)
    # Remove the prior debug validation APK so DirectRelease installs cleanly on a settled emulator.
    try:
        subprocess.run(["adb", "-s", SERIAL, "uninstall", pkg], env=env, check=False, timeout=30)
    except subprocess.TimeoutExpired:
        pass
    adb("logcat", "-b", "main", "-b", "system", "-b", "crash", "-c", phase="release-launch", env=env, timeout=15)
    adb("install", "-r", str(apk), phase="release-launch", env=env, timeout=120)
    try:
        resolved = adb(
            "shell", "cmd", "package", "resolve-activity", "--brief",
            "-a", "android.intent.action.MAIN", "-c", category, "-p", pkg,
            phase="release-launch", env=env, timeout=15, capture=True,
        ).strip().splitlines()
        activity = resolved[-1].strip() if resolved else ""
        if not activity.startswith(f"{pkg}/"):
            raise RuntimeError(f"cannot resolve launcher activity for {pkg}: {resolved!r}")
        start_out = adb(
            "shell", "am", "start", "-W", "-n", activity,
            "-a", "android.intent.action.MAIN", "-c", category,
            phase="release-launch", env=env, timeout=60, capture=True,
        )
        if "Error:" in start_out or "Status: ok" not in start_out:
            raise RuntimeError(f"release launcher did not start: {start_out.strip()!r}")
        deadline = time.monotonic() + 90
        started = False
        while time.monotonic() < deadline:
            log_text = read_logcat(env)
            if package_crashed(log_text, pkg):
                raise RuntimeError(f"R8-minified release APK crashed on launch; see {output / 'release-launch.log'}")
            if "iptv startup: fonts registered" in log_text and "iptv pip: supported" in log_text:
                started = True
                break
            time.sleep(1)
        if not started:
            raise RuntimeError(f"R8-minified release APK did not finish startup within 90s; see {output / 'release-launch.log'}")
        # Confirm no crash arrived right after startup and the process + activity remain live.
        if package_crashed(read_logcat(env), pkg):
            raise RuntimeError(f"R8-minified release APK crashed after startup; see {output / 'release-launch.log'}")
        pid_result = subprocess.run(
            [sys.executable, ADB_GUARD, "--phase", "release-launch", "--category", "shell",
             "--timeout", "15", "--", "adb", "-s", SERIAL, "shell", "pidof", pkg],
            env=env, check=False, capture_output=True, text=True, errors="replace",
        )
        pid = (pid_result.stdout or "").strip()
        if pid_result.returncode != 0 or not re.fullmatch(r"[0-9]+(?: [0-9]+)*", pid):
            raise RuntimeError(f"R8-minified release APK process exited after startup; see {output / 'release-launch.log'}")
        activities = adb("shell", "dumpsys", "activity", "activities", phase="release-launch", env=env, timeout=15, capture=True)
        package_name, act_name = activity.split("/", 1)
        expanded = package_name + "/" + (package_name + act_name if act_name.startswith(".") else act_name)
        if not any(
            re.search(r"(?:mResumedActivity|topResumedActivity|ResumedActivity)", line)
            and (activity in line or expanded in line)
            for line in activities.splitlines()
        ):
            raise RuntimeError(f"R8-minified release launcher {activity} is not resumed; see {output / 'release-launch.log'}")
        print(f"R8-minified release APK booted cleanly (pid {pid}, {activity})", flush=True)
    except Exception:
        (output / "release-launch.log").write_text(read_logcat(env), encoding="utf-8", errors="replace")
        raise
    finally:
        try:
            subprocess.run(["adb", "-s", SERIAL, "uninstall", pkg], env=env, check=False, timeout=30)
        except subprocess.TimeoutExpired:
            pass


def run_smoke(apk, env, output):
    for attempt in range(2):
        process = subprocess.Popen(["bash", SMOKE, SERIAL, apk], env=env, start_new_session=True)
        try:
            status = process.wait()
        finally:
            stop(process, 2)
        crash = output / "crash.log"
        if status == 0 or attempt or not crash.is_file() or "DeadSystemException" not in crash.read_text(errors="replace"):
            return status
        print("emulator system died; rebooting for one more run", flush=True)
        adb("reboot", phase="system recovery", env=env, timeout=30)
        adb("wait-for-device", phase="system recovery", env=env, timeout=120)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=("google_apis", "android-tv"))
    parser.add_argument("profile", choices=("pixel_tablet", "tv_1080p"))
    parser.add_argument("apk", type=Path)
    parser.add_argument("--release-apk", type=Path, default=None)
    args = parser.parse_args()

    sdk_path = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    if not sdk_path:
        parser.error("set ANDROID_HOME or ANDROID_SDK_ROOT to the Android SDK")
    sdk = Path(sdk_path)
    env = dict(os.environ, ANDROID_HOME=sdk_path,
               PATH=os.pathsep.join((str(sdk / "platform-tools"), os.environ["PATH"])))
    tools, image = prepare_sdk(sdk, args.target, env)
    for port in (PORT, PORT + 1):
        with socket.socket() as listener:
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(("127.0.0.1", port))
    output = Path(env.get("IPTV_SMOKE_OUT", "target/android-smoke"))
    output.mkdir(parents=True, exist_ok=True)
    name = "patina-validation-" + uuid.uuid4().hex
    with tempfile.TemporaryDirectory(prefix="patina-ci-avd-", dir=env.get("RUNNER_TEMP")) as directory:
        env.update(ANDROID_AVD_HOME=directory, IPTV_SMOKE_DISPOSABLE_AVD=name, ANDROID_SERIAL=SERIAL)
        subprocess.run([tools / "avdmanager", "create", "avd", "-n", name, "--package", image,
                        "--device", args.profile], env=env, input="no\n", text=True, check=True, timeout=60)
        config = Path(directory) / f"{name}.avd/config.ini"
        with config.open("a") as stream:
            stream.write(avd_config(args.profile))

        # Start ADB first so the emulator can read the runner's host key at boot.
        subprocess.run([sdk / "platform-tools/adb", "start-server"], env=env, check=True, timeout=30)
        # The smoke script clears its own *.log files at the start of each attempt.
        with (output / "emulator.txt").open("w") as log:
            emulator = subprocess.Popen([sdk / "emulator/emulator", "-avd", name, "-port", str(PORT), "-no-window",
                                         "-no-snapshot", "-no-audio", "-no-boot-anim", "-gpu", "swiftshader"],
                                        stdout=log, stderr=subprocess.STDOUT, env=env, start_new_session=True)
            try:
                wait_for_boot(emulator, name, env)
                status = run_smoke(args.apk, env, output)
                if status == 0 and args.release_apk is not None:
                    verify_release_launch(args.release_apk, args.target, env, output)
                return status
            finally:
                stop(emulator, 3)


if __name__ == "__main__":
    def interrupted(signum, _frame):
        # Let the first interruption stop the owned processes and remove their AVD.
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    sys.exit(main())
