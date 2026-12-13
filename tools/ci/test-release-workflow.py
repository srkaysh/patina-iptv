#!/usr/bin/env python3
"""A rehearsal is routed away from the release credentials, and nothing else is.

The first half runs tools/ci/release-plan.py. The second half reads
.github/workflows/release.yml and evaluates its own expressions for each kind
of run, with every secret set to a recognizable value: the signing jobs of a
rehearsal must select the `release-rehearsal` environment and hand no secret
to any step, and every other run must select `release` and hand over all of
them.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
PLAN = Path(__file__).with_name("release-plan.py")
WORKFLOW = ROOT / ".github/workflows/release.yml"


# --- The subset of GitHub Actions expressions the workflow uses -------------

TOKEN = re.compile(r"\s*(?:(?P<string>'(?:[^']|'')*')|(?P<number>\d+(?:\.\d+)?)|(?P<name>[A-Za-z_][A-Za-z0-9_-]*)"
                   r"|(?P<operator>&&|\|\||==|!=|[!().,]))")


def tokens(text):
    position, found = 0, []
    text = text.rstrip()
    while position < len(text):
        match = TOKEN.match(text, position)
        if match is None:
            raise ValueError(f"cannot read expression at {text[position:]!r}")
        found.append((match.lastgroup, match.group(match.lastgroup)))
        position = match.end()
    return found


def truthy(value):
    return not (value is None or value is False or value == "" or (type(value) in (int, float) and value == 0))


def number(value):
    if value is None or value == "":
        return 0.0
    if isinstance(value, bool):
        return 1.0 if value else 0.0
    try:
        return float(value)
    except ValueError:
        return float("nan")


def equal(left, right):
    """GitHub's loose equality: strings ignore case, other mixes compare as numbers."""
    if isinstance(left, str) and isinstance(right, str):
        return left.lower() == right.lower()
    if type(left) is type(right):
        return left == right
    return number(left) == number(right)


def render(value):
    """What a step sees when the value lands in `env:` or `with:`."""
    if value is None:
        return ""
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, float) and value.is_integer():
        return str(int(value))
    return str(value)


class Evaluation:
    def __init__(self, text, contexts):
        self.tokens, self.position, self.contexts = tokens(text), 0, contexts

    def peek(self):
        return self.tokens[self.position] if self.position < len(self.tokens) else (None, None)

    def take(self, value=None):
        kind, text = self.peek()
        if kind is None or (value is not None and text != value):
            raise ValueError(f"expected {value or 'more'} at token {self.position}")
        self.position += 1
        return kind, text

    def result(self):
        value = self.either()
        if self.position != len(self.tokens):
            raise ValueError("unexpected trailing tokens")
        return value

    def either(self):
        value = self.both()
        while self.peek()[1] == "||":
            self.take()
            other = self.both()
            value = value if truthy(value) else other
        return value

    def both(self):
        value = self.comparison()
        while self.peek()[1] == "&&":
            self.take()
            other = self.comparison()
            value = other if truthy(value) else value
        return value

    def comparison(self):
        value = self.negation()
        while self.peek()[1] in ("==", "!="):
            operator = self.take()[1]
            other = self.negation()
            value = equal(value, other) if operator == "==" else not equal(value, other)
        return value

    def negation(self):
        if self.peek()[1] == "!":
            self.take()
            return not truthy(self.negation())
        return self.primary()

    def primary(self):
        kind, text = self.take()
        if text == "(":
            value = self.either()
            self.take(")")
            return value
        if kind == "string":
            return text[1:-1].replace("''", "'")
        if kind == "number":
            return float(text)
        if kind != "name":
            raise ValueError(f"unexpected {text!r}")
        if self.peek()[1] == "(":
            return self.call(text)
        if text in ("true", "false", "null"):
            return {"true": True, "false": False, "null": None}[text]
        value = self.contexts.get(text)
        while self.peek()[1] == ".":
            self.take()
            key = self.take()[1]
            value = value.get(key) if isinstance(value, dict) else None
        return value

    def call(self, name):
        self.take("(")
        arguments = []
        while self.peek()[1] != ")":
            arguments.append(self.either())
            if self.peek()[1] == ",":
                self.take()
        self.take(")")
        if name == "format":
            return re.sub(r"\{(\d+)\}", lambda match: render(arguments[1 + int(match[1])]), arguments[0])
        if name == "startsWith":
            return render(arguments[0]).lower().startswith(render(arguments[1]).lower())
        if name == "always":
            return True
        if name == "cancelled":
            return self.contexts.get("workflow_cancelled", False)
        raise ValueError(f"function {name} is not modeled by this test")


def evaluate(text, contexts):
    return Evaluation(text, contexts).result()


# --- The workflow, as text ---------------------------------------------------

EXPRESSION = re.compile(r"\$\{\{(.*?)\}\}", re.S)
SECRET_NAMES = sorted(set(re.findall(r"\bsecrets\.([A-Z0-9_]+)", WORKFLOW.read_text())))
# Package signing, then the update manifest's own key in its own environment.
PACKAGE_SIGNING_JOBS = ("sign", "windows-sign")
SIGNING_JOBS = (*PACKAGE_SIGNING_JOBS, "sign-manifest")
ENVIRONMENTS = {"sign": "release", "windows-sign": "release", "sign-manifest": "update-signing"}


def jobs(path=WORKFLOW):
    """{job name: its text}. The file indents jobs by two spaces."""
    text = path.read_text()
    body = text[text.index("\njobs:\n") + len("\njobs:\n"):]
    starts = list(re.finditer(r"^  ([A-Za-z0-9_-]+):[ \t]*$", body, re.M))
    return {match[1]: body[match.start():(starts[index + 1].start() if index + 1 < len(starts) else len(body))]
            for index, match in enumerate(starts)}


def without_comments(text):
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))


def run(event, ref, rehearsal=None, secrets=True, platforms="android-desktop", require_publish_approval=False):
    """The contexts of one run. `inputs` is empty unless the run is manual."""
    inputs = ({"rehearsal": rehearsal, "platforms": platforms, "require_publish_approval": require_publish_approval}
              if rehearsal is not None else {})
    return {
        "github": {"event_name": event, "ref": ref, "ref_name": ref.rsplit("/", 1)[-1], "run_id": "1001",
                   "token": "synthetic-token", "repository": "synthetic-owner/synthetic-repo"},
        "needs": {**{name: {"result": "success"} for name in ("plan", "tests", "package", "sign", "windows-sign",
                                                              "verify-windows", "sign-manifest")},
                  "approve-publish": {"result": "skipped"},
                  "manifest": {"result": "success", "outputs": {"sign": "true"}}},
        "inputs": inputs,
        "secrets": {name: f"SYNTHETIC-{name}" for name in SECRET_NAMES} if secrets else {},
    }


TAG_PUSH = dict(event="push", ref="refs/tags/v9.8.7")
MANUAL = dict(event="workflow_dispatch", ref="refs/heads/master", rehearsal=False)
REHEARSAL = dict(event="workflow_dispatch", ref="refs/heads/synthetic-branch", rehearsal=True)
# Runs GitHub cannot start today. A rehearsal must still need both conditions.
REHEARSAL_INPUT_WITHOUT_DISPATCH = dict(event="push", ref="refs/tags/v9.8.7", rehearsal=True)
OTHER_EVENT = dict(event="schedule", ref="refs/heads/master")
REAL_RUNS = {"tag push": TAG_PUSH, "manual run": MANUAL, "rehearsal input on a push": REHEARSAL_INPUT_WITHOUT_DISPATCH,
             "another event": OTHER_EVENT}


class Workflow(unittest.TestCase):
    def setUp(self):
        self.jobs = jobs()

    def environment(self, job, **scenario):
        declared = re.findall(r"^    environment:[ \t]*\n      name:[ \t]*\$\{\{(.*)\}\}[ \t]*$", self.jobs[job], re.M)
        self.assertEqual(len(declared), 1, f"{job} must name its environment with one expression")
        return render(evaluate(declared[0], run(**scenario)))

    def secret_expressions(self, job):
        found = [text for text in EXPRESSION.findall(without_comments(self.jobs[job])) if "secrets" in text]
        self.assertTrue(found, job)
        return found

    def test_the_file_is_read_as_expected(self):
        self.assertEqual(set(self.jobs), {"plan", "tests", "windows-sign", "verify-windows", "verify-published", "package", "sign",
                                          "manifest", "sign-manifest", "approve-publish", "publish"})
        self.assertGreaterEqual(len(SECRET_NAMES), 20)
        for name in ("ANDROID_KEYSTORE_BASE64", "ANDROID_STORE_PASSWORD", "ANDROID_KEY_PASSWORD", "ANDROID_KEY_ALIAS",
                     "MACOS_CERTIFICATE_BASE64", "APPLE_APP_PASSWORD", "AZURE_CLIENT_SECRET", "IOS_PROFILE_BASE64"):
            self.assertIn(name, SECRET_NAMES)

    def test_only_the_signing_jobs_use_an_environment_or_secrets(self):
        for name, text in self.jobs.items():
            code = without_comments(text)
            with self.subTest(job=name):
                self.assertEqual("environment:" in code, name in (*SIGNING_JOBS, "approve-publish"))
                self.assertEqual("secrets" in code.replace("AZURE_* secrets", ""), name in SIGNING_JOBS)
        head = WORKFLOW.read_text().split("\njobs:\n")[0]
        self.assertNotIn("secrets.", head)

    def test_secrets_are_only_read_by_name_inside_expressions(self):
        """No `secrets: inherit`, `toJSON(secrets)` or `secrets[...]`, which this test could not follow."""
        for job in SIGNING_JOBS:
            code = without_comments(self.jobs[job]).replace("AZURE_* secrets", "")
            outside = EXPRESSION.sub("", code)
            self.assertNotIn("secrets", outside, job)
            for text in self.secret_expressions(job):
                self.assertEqual(len(re.findall(r"\bsecrets\b", text)), len(re.findall(r"\bsecrets\.[A-Z0-9_]+\b", text)), text)

    def test_a_rehearsal_signs_in_the_rehearsal_environment(self):
        for job in SIGNING_JOBS:
            self.assertEqual(self.environment(job, **REHEARSAL), "release-rehearsal", job)
            # Whatever branch or tag it is started from.
            self.assertEqual(self.environment(job, **{**REHEARSAL, "ref": "refs/heads/master"}), "release-rehearsal", job)

    def test_every_other_run_signs_in_the_protected_release_environment(self):
        for job in SIGNING_JOBS:
            for name, scenario in REAL_RUNS.items():
                with self.subTest(job=job, run=name):
                    self.assertEqual(self.environment(job, **scenario), ENVIRONMENTS[job])
            # A manual run on a branch is refused by the plan; were it not, the
            # environment's own protection rules still apply to it.
            self.assertEqual(self.environment(job, **{**MANUAL, "ref": "refs/heads/synthetic-branch"}), ENVIRONMENTS[job], job)

    def test_a_rehearsal_hands_no_secret_to_any_step(self):
        contexts = run(**REHEARSAL)
        for job in SIGNING_JOBS:
            for text in self.secret_expressions(job):
                with self.subTest(job=job, expression=text.strip()):
                    self.assertIn(render(evaluate(text, contexts)), ("", "false"))

    def test_every_other_run_receives_every_secret(self):
        for job in SIGNING_JOBS:
            for text in self.secret_expressions(job):
                name = re.search(r"\bsecrets\.([A-Z0-9_]+)", text)[1]
                for run_name, scenario in REAL_RUNS.items():
                    with self.subTest(job=job, expression=text.strip(), run=run_name):
                        self.assertIn(render(evaluate(text, run(**scenario))), (f"SYNTHETIC-{name}", "true"))
                        # Unset secrets stay empty: the signing scripts decide what that means.
                        self.assertIn(render(evaluate(text, run(**scenario, secrets=False))), ("", "false"))

    def test_presence_flags_are_true_only_with_the_secret_outside_a_rehearsal(self):
        flags = [text for job in SIGNING_JOBS for text in self.secret_expressions(job) if "!=" in text]
        # Six Azure settings and the macOS certificate decide "signed" or "unsigned preview".
        self.assertEqual(len(flags), 7)
        for text in flags:
            self.assertIs(evaluate(text, run(**TAG_PUSH)), True, text)
            self.assertIs(evaluate(text, run(**TAG_PUSH, secrets=False)), False, text)
            self.assertIs(evaluate(text, run(**REHEARSAL)), False, text)

    def android_step(self):
        steps = re.split(r"^      - ", self.jobs["sign"], flags=re.M)
        found = [step for step in steps if "tools/ci/sign-android.sh" in step]
        self.assertEqual(len(found), 1)
        return found[0]

    def test_the_android_step_is_told_whether_it_is_a_rehearsal_and_given_the_keystore_only_otherwise(self):
        step = self.android_step()
        self.assertIn("if: matrix.platform == 'android'", step)
        self.assertIn("run: bash tools/ci/sign-android.sh\n", step)
        values = dict(re.findall(r"^          ([A-Z_]+): \$\{\{(.*)\}\}$", step, re.M))
        self.assertEqual(set(values), {"REHEARSAL", "KEYSTORE", "STORE_PASSWORD", "KEY_PASSWORD", "KEY_ALIAS"})

        def seen(**scenario):
            return {name: render(evaluate(text, run(**scenario))) for name, text in values.items()}

        self.assertEqual(seen(**REHEARSAL), {"REHEARSAL": "true", "KEYSTORE": "", "STORE_PASSWORD": "", "KEY_PASSWORD": "",
                                             "KEY_ALIAS": ""})
        for name, scenario in REAL_RUNS.items():
            with self.subTest(run=name):
                self.assertEqual(seen(**scenario), {
                    "REHEARSAL": "false", "KEYSTORE": "SYNTHETIC-ANDROID_KEYSTORE_BASE64",
                    "STORE_PASSWORD": "SYNTHETIC-ANDROID_STORE_PASSWORD", "KEY_PASSWORD": "SYNTHETIC-ANDROID_KEY_PASSWORD",
                    "KEY_ALIAS": "SYNTHETIC-ANDROID_KEY_ALIAS"})
                # Without its secrets a release is not a rehearsal: sign-android.sh then fails.
                self.assertEqual(seen(**scenario, secrets=False)["REHEARSAL"], "false")

    def test_no_job_signs_android_packages_any_other_way(self):
        code = without_comments(WORKFLOW.read_text())
        self.assertEqual(code.count("tools/ci/sign-android.sh"), 1)
        self.assertNotIn("package-android.sh", code)
        for forbidden in ("IPTV_DEBUG_SIGNED_RELEASE", "debug.keystore", "keytool"):
            self.assertNotIn(forbidden, code)

    def test_signing_material_is_removed_whatever_happened(self):
        steps = re.split(r"^      - ", self.jobs["sign"], flags=re.M)
        removal = [step for step in steps if step.startswith("name: Remove signing material")]
        self.assertEqual(len(removal), 1)
        self.assertIn("if: always()", removal[0])
        for name in ("release.jks", "rehearsal-android.p12"):
            self.assertIn(f'"$RUNNER_TEMP/{name}"', removal[0])
        self.assertGreater(self.jobs["sign"].index(removal[0]), self.jobs["sign"].index(self.android_step()))

    def test_the_plan_is_given_the_same_rehearsal_decision(self):
        step = [part for part in re.split(r"^      - ", self.jobs["plan"], flags=re.M) if "release-plan.py" in part]
        self.assertEqual(len(step), 1)
        values = dict(re.findall(r"^          ([A-Z_]+): \$\{\{(.*)\}\}$", step[0], re.M))
        self.assertEqual(set(values), {"EVENT_NAME", "REF", "PLATFORMS", "REHEARSAL", "PROMOTE_TAG", "VALIDATION_RUN",
                                       "REQUIRE_PUBLISH_APPROVAL"})
        self.assertEqual(render(evaluate(values["PROMOTE_TAG"], run(**MANUAL))), "")
        self.assertEqual(render(evaluate(values["VALIDATION_RUN"], run(**MANUAL))), "")
        self.assertEqual(render(evaluate(values["REQUIRE_PUBLISH_APPROVAL"], run(**MANUAL))), "false")
        self.assertEqual(render(evaluate(values["REQUIRE_PUBLISH_APPROVAL"], run(**TAG_PUSH))), "false")
        self.assertEqual(render(evaluate(values["REQUIRE_PUBLISH_APPROVAL"], run(**REHEARSAL))), "false")
        self.assertEqual(render(evaluate(values["REQUIRE_PUBLISH_APPROVAL"],
                                         run(**{**MANUAL, "require_publish_approval": True}))), "true")
        self.assertEqual(render(evaluate(values["REHEARSAL"], run(**REHEARSAL))), "true")
        for name, scenario in REAL_RUNS.items():
            self.assertEqual(render(evaluate(values["REHEARSAL"], run(**scenario))), "false", name)
        self.assertEqual(render(evaluate(values["PLATFORMS"], run(**TAG_PUSH))), "android-desktop")
        self.assertEqual(render(evaluate(values["PLATFORMS"], run(**{**MANUAL, "platforms": "all"}))), "all")
        # Every packaging and signing job waits for the plan's refusals.
        for job in ("package", "sign"):
            needs = re.search(r"^    needs: \[(.*)\]$", self.jobs[job], re.M)[1].split(", ")
            self.assertIn("plan", needs, job)
        self.assertIn("package", re.search(r"^    needs: \[(.*)\]$", self.jobs["windows-sign"], re.M)[1])

    def test_tag_pushes_and_promotions_require_release_notes_covering_every_pull_request(self):
        plan = self.jobs["plan"]
        steps = re.split(r"^      - ", plan, flags=re.M)
        pushed = [part for part in steps if part.startswith("name: Require release notes covering every merged")]
        promoted = [part for part in steps if part.startswith("name: Require release notes covering every pull request of")]
        self.assertEqual((len(pushed), len(promoted)), (1, 1))
        promotion = run(**MANUAL)
        promotion["inputs"]["promote_tag"] = "v9.8.7"
        cases = {"tag push": (TAG_PUSH, True, False), "promotion": (None, False, True),
                 "manual run": (MANUAL, False, False), "rehearsal": (REHEARSAL, False, False)}
        for name, (scenario, push_runs, promotion_runs) in cases.items():
            contexts = promotion if scenario is None else run(**scenario)
            for step, expected in ((pushed[0], push_runs), (promoted[0], promotion_runs)):
                condition = re.search(r"^        if: (.*)$", step, re.M)[1]
                with self.subTest(case=name, step=step.split("\n", 1)[0]):
                    self.assertIs(bool(evaluate(condition, contexts)), expected)
        # The checks read the tag's history (without blobs until read), after
        # the plan's own refusals and before anything is selected or built.
        checkout = plan.split("actions/checkout", 1)[1].split("      - ", 1)[0]
        self.assertIn("filter: blob:none", checkout)
        depth = re.search(r"fetch-depth: \$\{\{(.*)\}\}", checkout)[1]
        for contexts in (run(**TAG_PUSH), promotion):
            self.assertEqual(render(evaluate(depth, contexts)), "0")
        self.assertEqual(render(evaluate(depth, run(**MANUAL))), "1")
        self.assertLess(plan.index("release-plan.py"), plan.index(pushed[0]))
        self.assertLess(plan.index(promoted[0]), plan.index("release-candidate.py select"))
        self.assertIn('git show "$tag:CHANGELOG.md" > "$notes"', promoted[0])
        self.assertIn('--ref "$tag" --changelog "$notes"', promoted[0])

    def test_update_json_carries_the_release_notes_the_plan_checked(self):
        plan, manifest = self.jobs["plan"], self.jobs["manifest"]
        steps = re.split(r"^      - ", plan, flags=re.M)
        kept = [part for part in steps if part.startswith("name: Keep the release notes this run checks")]
        upload = [part for part in steps if "name: validated-changelog" in part]
        self.assertEqual((len(kept), len(upload)), (1, 1))
        # Every run keeps and uploads them; the checks read and replace that file.
        self.assertNotRegex(kept[0], r"(?m)^        if:")
        self.assertNotRegex(upload[0], r"(?m)^        if:")
        self.assertIn("uses: actions/upload-artifact@", upload[0])
        self.assertIn("path: ${{ runner.temp }}/validated-changelog/CHANGELOG.md", upload[0])
        self.assertIn("if-no-files-found: error", upload[0])
        for name in ("every merged pull request", "every pull request of the promoted tag"):
            check = plan.index(f"name: Require release notes covering {name}")
            self.assertLess(plan.index(kept[0]), check)
            self.assertLess(check, plan.index(upload[0]))
        self.assertIn('--changelog "$RUNNER_TEMP/validated-changelog/CHANGELOG.md"', plan)
        # The manifest stages exactly that file, never its own checkout's.
        self.assertIn("plan", re.search(r"^    needs: \[(.*)\]$", manifest, re.M)[1].split(", "))
        download = manifest.split("name: validated-changelog\n", 1)
        self.assertEqual(len(download), 2)
        self.assertIn("download-artifact@", download[0].rsplit("      - ", 1)[1])
        stage = manifest.split("sign-update-manifest.py stage", 1)[1].split("\n", 1)[0]
        self.assertEqual(stage.split()[3], "validated-changelog/CHANGELOG.md")
        self.assertNotIn(" CHANGELOG.md", without_comments(manifest))

    def test_candidate_and_fallback_routes_preserve_every_signing_gate(self):
        def contexts(candidate='', tests='success', package='success', plan='success'):
            value = run(**TAG_PUSH)
            value['needs'].update(plan={'result': plan, 'outputs': {'candidate': candidate}},
                                  tests={'result': tests}, package={'result': package})
            return value
        for candidate, tests, package, plan, allowed in (
                ('', 'success', 'success', 'success', True),
                ('17', 'skipped', 'skipped', 'success', True),
                ('', 'skipped', 'skipped', 'success', False),
                ('17', 'skipped', 'failure', 'success', False),
                ('17', 'failure', 'skipped', 'success', False),
                ('17', 'skipped', 'skipped', 'failure', False),
                ('', 'success', 'failure', 'success', False)):
            for job in PACKAGE_SIGNING_JOBS:
                condition = re.search(r'^    if: (.*)$', self.jobs[job], re.M)[1]
                with self.subTest(candidate=candidate, tests=tests, package=package, plan=plan, job=job):
                    self.assertEqual(truthy(evaluate(condition, contexts(candidate, tests, package, plan))), allowed)
        condition = re.search(r'^    if: (.*)$', self.jobs['package'], re.M)[1]
        self.assertTrue(truthy(evaluate(condition, contexts())))
        self.assertFalse(truthy(evaluate(condition, contexts('17', 'skipped', 'skipped'))))
        # Publication may proceed after deliberate test/build skips only when
        # the verified plan and every final-artifact stage passed.
        condition = re.search(r'^    if: (.*)$', self.jobs['publish'], re.M)[1]
        value = contexts('17', 'skipped', 'skipped')
        self.assertTrue(truthy(evaluate(condition, value)))
        for stage in ('sign', 'windows-sign', 'verify-windows'):
            value['needs'][stage]['result'] = 'failure'
            self.assertFalse(truthy(evaluate(condition, value)), stage)
            value['needs'][stage]['result'] = 'success'

    def test_candidate_reuse_covers_tag_pushes_and_master_android_desktop_sign_only_runs(self):
        step = self.step("plan", "release-candidate.py select")
        expression = re.search(r"^          CANDIDATE_REUSE: \$\{\{(.*)\}\}$", step, re.M)[1]
        promoted = run(**MANUAL)
        promoted["inputs"]["promote_tag"] = "v9.8.7"
        cases = (
            ("tag push", run(**TAG_PUSH), "true"),
            ("manual master android-desktop sign-only", run(**MANUAL), "true"),
            ("manual master default platforms (omitted)", run(**{**MANUAL, "platforms": ""}), "true"),
            ("manual master promotion", promoted, "false"),
            ("rehearsal on branch", run(**REHEARSAL), "false"),
            ("rehearsal on master", run(**{**REHEARSAL, "ref": "refs/heads/master"}), "false"),
            ("manual non-master ref", run(**{**MANUAL, "ref": "refs/heads/synthetic-branch"}), "false"),
            ("manual master android only", run(**{**MANUAL, "platforms": "android"}), "false"),
            ("manual master desktop only", run(**{**MANUAL, "platforms": "desktop"}), "false"),
            ("manual master all platforms", run(**{**MANUAL, "platforms": "all"}), "false"),
            ("push to master branch", run("push", "refs/heads/master"), "false"),
            ("other event", run(**OTHER_EVENT), "false"),
        )
        for name, contexts, expected in cases:
            with self.subTest(case=name):
                self.assertEqual(render(evaluate(expression, contexts)), expected)

    def test_tag_push_and_verified_promotion_publish_and_rehearsal_owns_a_throwaway_tag(self):
        publish = self.jobs["publish"]
        condition = re.search(r"^    if: (.*)$", publish, re.M)[1]
        tag = re.search(r"^      TAG: \$\{\{(.*)\}\}$", publish, re.M)[1]
        flag = re.search(r'if \[ "\$\{\{(.*)\}\}" = "true" \]; then\n\s+rehearsal_flag="--rehearsal"', publish)[1]
        self.assertIs(truthy(evaluate(condition, run(**TAG_PUSH))), True)
        self.assertIs(truthy(evaluate(condition, run(**REHEARSAL))), True)
        self.assertIs(truthy(evaluate(condition, run(**MANUAL))), False)
        promoted = run(**MANUAL)
        promoted["inputs"]["promote_tag"] = "v9.8.7"
        self.assertIs(truthy(evaluate(condition, promoted)), False, "a requested tag alone cannot publish")
        promoted["needs"]["plan"]["outputs"] = {"candidate": "17", "commit": "a" * 40}
        promoted["needs"]["tests"]["result"] = "skipped"
        promoted["needs"]["package"]["result"] = "skipped"
        self.assertIs(truthy(evaluate(condition, promoted)), True)
        self.assertEqual(evaluate(tag, promoted), "v9.8.7")
        for job in PACKAGE_SIGNING_JOBS:
            gate = re.search(r"^    if: (.*)$", self.jobs[job], re.M)[1]
            self.assertTrue(truthy(evaluate(gate, promoted)), job)
        for job in ("verify-windows", "sign", "windows-sign"):
            promoted["needs"][job]["result"] = "failure"
            self.assertFalse(truthy(evaluate(condition, promoted)), job)
            promoted["needs"][job]["result"] = "success"
        self.assertEqual(evaluate(tag, run(**TAG_PUSH)), "v9.8.7")
        self.assertEqual(evaluate(tag, run(**REHEARSAL)), "rehearsal-1001")
        # --rehearsal is what keeps the release a draft (tools/ci/test-publish-release.py).
        self.assertEqual(render(evaluate(flag, run(**REHEARSAL))), "true")
        self.assertEqual(render(evaluate(flag, run(**TAG_PUSH))), "false")
        for step in ("rehearsal.py create", "rehearsal.py cleanup"):
            self.assertIn(f'python3 tools/ci/{step} "$TAG" "$GITHUB_SHA"', publish)
        # The publication rights stay in the one job that has no signing secret.
        self.assertNotIn("environment:", publish)
        self.assertEqual(without_comments(WORKFLOW.read_text()).count("contents: write"), 1)
        # The manifest is built for every publication, with the same gate.
        self.assertEqual(re.search(r"^    if: (.*)$", self.jobs["manifest"], re.M)[1], condition.split(" && needs.manifest.result")[0])
        self.assertEqual(re.search(r"^      TAG: \$\{\{(.*)\}\}$", self.jobs["manifest"], re.M)[1], tag)
        self.assertEqual(re.search(r"^      TAG: \$\{\{(.*)\}\}$", self.jobs["sign-manifest"], re.M)[1], tag)

    def step(self, job, marker):
        found = [step for step in re.split(r"^      - ", self.jobs[job], flags=re.M) if marker in step]
        self.assertEqual(len(found), 1, marker)
        return found[0]

    def test_publication_waits_for_a_signed_manifest_unless_no_key_is_committed(self):
        condition = re.search(r"^    if: (.*)$", self.jobs["publish"], re.M)[1]
        for manifest, sign, signature, allowed in (
                ("success", "true", "success", True),
                ("success", "false", "skipped", True),
                ("success", "true", "skipped", False),
                ("success", "true", "failure", False),
                ("success", "true", "cancelled", False),
                ("failure", "false", "skipped", False),
                ("skipped", "", "skipped", False)):
            for scenario in (TAG_PUSH, REHEARSAL):
                contexts = run(**scenario)
                contexts["needs"]["manifest"] = {"result": manifest, "outputs": {"sign": sign}}
                contexts["needs"]["sign-manifest"] = {"result": signature}
                with self.subTest(manifest=manifest, sign=sign, signature=signature, run=scenario["event"]):
                    self.assertIs(truthy(evaluate(condition, contexts)), allowed)
        self.assertIn("manifest", re.search(r"^    needs: \[(.*)\]$", self.jobs["publish"], re.M)[1].split(", "))
        self.assertIn("sign-manifest", re.search(r"^    needs: \[(.*)\]$", self.jobs["publish"], re.M)[1].split(", "))
        self.assertIn("approve-publish", re.search(r"^    needs: \[(.*)\]$", self.jobs["publish"], re.M)[1].split(", "))

    def test_publish_approval_gate_is_opt_in_isolated_and_fail_closed(self):
        head = WORKFLOW.read_text().split("\njobs:\n")[0]
        self.assertRegex(
            head,
            r"require_publish_approval:\n\s+description: .+\n\s+type: boolean\n\s+default: false\n",
        )
        gate = self.jobs["approve-publish"]
        publish = self.jobs["publish"]
        # The approval gate holds zero secrets and zero write permissions.
        self.assertIn("    environment:\n      name: release-publish\n", gate)
        self.assertEqual(re.search(r"^    permissions:\n((?:      .*\n)+)", gate, re.M)[1], "      contents: read\n")
        self.assertNotIn("secrets", without_comments(gate))
        self.assertNotIn("id-token", gate)
        self.assertNotIn("attestations", gate)
        self.assertNotIn("environment:", publish)
        self.assertNotIn("secrets", without_comments(publish))
        gate_needs = re.search(r"^    needs: \[(.*)\]$", gate, re.M)[1].split(", ")
        self.assertEqual(
            gate_needs,
            ["plan", "tests", "package", "sign", "windows-sign", "verify-windows", "manifest", "sign-manifest"],
        )
        gate_if = re.search(r"^    if: (.*)$", gate, re.M)[1]
        publish_if = re.search(r"^    if: (.*)$", publish, re.M)[1]

        def promoted(require_approval=False, approval_result="skipped", rehearsal=False):
            contexts = run(**{**MANUAL, "rehearsal": rehearsal, "require_publish_approval": require_approval})
            contexts["inputs"]["promote_tag"] = "v9.8.7"
            contexts["needs"]["plan"]["outputs"] = {"candidate": "17", "commit": "a" * 40}
            contexts["needs"]["tests"]["result"] = "skipped"
            contexts["needs"]["package"]["result"] = "skipped"
            contexts["needs"]["approve-publish"]["result"] = approval_result
            return contexts

        # Without require_publish_approval (or on tag push / rehearsal), the gate is skipped and publish runs directly.
        for name, contexts in (
            ("tag push", run(**TAG_PUSH)),
            ("rehearsal", run(**REHEARSAL)),
            ("direct promotion", promoted(require_approval=False)),
        ):
            with self.subTest(direct=name):
                self.assertFalse(truthy(evaluate(gate_if, contexts)))
                self.assertTrue(truthy(evaluate(publish_if, contexts)))

        # Non-publishable dispatches never enter the gate even if require_publish_approval is set.
        for name, contexts in (
            ("manual dry-run", run(**{**MANUAL, "require_publish_approval": True})),
            ("rehearsal with approval", run(**{**REHEARSAL, "require_publish_approval": True})),
            ("rehearsal with promoted outputs", promoted(require_approval=True, rehearsal=True)),
        ):
            with self.subTest(refused=name):
                self.assertFalse(truthy(evaluate(gate_if, contexts)))

        # A promotion with require_publish_approval=true pauses in approve-publish after signing and manifest jobs.
        gated = promoted(require_approval=True, approval_result="success")
        self.assertTrue(truthy(evaluate(gate_if, gated)))
        self.assertTrue(truthy(evaluate(publish_if, gated)))

        # Without a committed manifest key, sign-manifest is skipped and approve-publish still runs.
        no_key = promoted(require_approval=True, approval_result="success")
        no_key["needs"]["manifest"] = {"result": "success", "outputs": {"sign": "false"}}
        no_key["needs"]["sign-manifest"] = {"result": "skipped"}
        self.assertTrue(truthy(evaluate(gate_if, no_key)))
        self.assertTrue(truthy(evaluate(publish_if, no_key)))

        # Cancellation or any failed signing/manifest stage prevents the approval gate from opening.
        cancelled = promoted(require_approval=True)
        cancelled["workflow_cancelled"] = True
        self.assertFalse(truthy(evaluate(gate_if, cancelled)))
        for stage in ("plan", "sign", "windows-sign", "verify-windows", "manifest", "sign-manifest"):
            broken = promoted(require_approval=True)
            broken["needs"][stage]["result"] = "failure"
            with self.subTest(failed_stage=stage):
                self.assertFalse(truthy(evaluate(gate_if, broken)))

        # Fail closed: if approval was requested, publish refuses unless approve-publish succeeded.
        for bad_result in ("skipped", "failure", "cancelled"):
            with self.subTest(approval_result=bad_result):
                self.assertFalse(truthy(evaluate(publish_if, promoted(require_approval=True, approval_result=bad_result))))

    def test_the_manifest_signer_reads_only_and_gets_only_its_own_key(self):
        job = self.jobs["sign-manifest"]
        self.assertEqual(re.search(r"^    permissions:\n((?:      .*\n)+)", job, re.M)[1], "      contents: read\n")
        self.assertNotIn("id-token", job)
        # The update manifest key and Sparkle's own appcast key, nothing else.
        self.assertEqual(set(re.findall(r"\bsecrets\.([A-Z0-9_]+)", job)), {"UPDATE_MANIFEST_KEY", "SPARKLE_ED_KEY"})
        for name, text in self.jobs.items():
            if name != "sign-manifest":
                self.assertNotIn("UPDATE_MANIFEST_KEY", text, name)
                self.assertNotIn("SPARKLE_ED_KEY", text, name)
        appcast = self.step("sign-manifest", "sparkle-appcast.py sign ")
        self.assertIn("SPARKLE_ED_KEY: ${{ !(github.event_name == 'workflow_dispatch' && inputs.rehearsal) && "
                      "secrets.SPARKLE_ED_KEY || '' }}", appcast)
        self.assertIn("throwaway=(--throwaway)", appcast)
        self.assertLess(job.index(self.step("sign-manifest", "on-master")), job.index(appcast))
        gate = re.search(r"^    if: (.*)$", job, re.M)[1]
        # always(): a promotion's skipped tests and package jobs must not skip it.
        self.assertTrue(gate.startswith("always() && "), gate)
        for manifest, sign, runs in (("success", "true", True), ("success", "false", False),
                                     ("failure", "true", False), ("skipped", "", False)):
            contexts = run(**TAG_PUSH)
            contexts["needs"]["manifest"] = {"result": manifest, "outputs": {"sign": sign}}
            with self.subTest(manifest=manifest, sign=sign):
                self.assertIs(truthy(evaluate(gate, contexts)), runs)
        # It always installs the pinned minisign, and the signer always runs minisign -V.
        install = self.step("sign-manifest", "install-minisign")
        signing = self.step("sign-manifest", "sign-update-manifest.py sign ")
        self.assertLess(job.index(install), job.index(signing))
        self.assertIn('--minisign "$RUNNER_TEMP/minisign/minisign"', signing)
        self.assertIn("throwaway=(--throwaway manifest)", signing)
        # Neither the job that builds the manifest nor the publisher holds a key.
        for name in ("manifest", "publish"):
            self.assertNotIn("secrets", without_comments(self.jobs[name]), name)

    def test_the_key_is_used_only_for_a_commit_on_master(self):
        job = self.jobs["sign-manifest"]
        self.assertIn("fetch-depth: 0", job)
        check = self.step("sign-manifest", "sign-update-manifest.py on-master")
        signing = self.step("sign-manifest", "sign-update-manifest.py sign ")
        self.assertLess(job.index(check), job.index(signing))
        self.assertNotIn("if:", check.split("run:")[0])
        self.assertNotIn("continue-on-error", job)
        self.assertIn('on-master "${PROMOTED_COMMIT:-$GITHUB_SHA}"', check)
        self.assertIn('if [ "$REHEARSAL" != true ]; then', check)
        values = dict(re.findall(r"^      ([A-Z_]+): \$\{\{(.*)\}\}$", job, re.M))
        self.assertEqual(render(evaluate(values["REHEARSAL"], run(**REHEARSAL))), "true")
        for name, scenario in REAL_RUNS.items():
            self.assertEqual(render(evaluate(values["REHEARSAL"], run(**scenario))), "false", name)
        promoted = run(**MANUAL)
        promoted["needs"]["plan"]["outputs"] = {"commit": "a" * 40}
        self.assertEqual(render(evaluate(values["PROMOTED_COMMIT"], promoted)), "a" * 40)

    def test_the_signed_manifest_joins_the_release_before_its_checksums(self):
        publish = self.jobs["publish"]
        adopt = self.step("publish", "sign-update-manifest.py adopt")
        checksums = self.step("publish", "publish-release.py checksums")
        self.assertLess(publish.index(adopt), publish.index(checksums))
        self.assertIn("--rehearsal-key manifest/rehearsal-update-manifest.pub", adopt)
        appcast = self.step("publish", "sparkle-appcast.py adopt")
        # After update.json joins dist (the appcast is checked against it), before SHA256SUMS.
        self.assertLess(publish.index(adopt), publish.index(appcast))
        self.assertLess(publish.index(appcast), publish.index(checksums))
        self.assertIn("--rehearsal-key manifest/rehearsal-sparkle-key.txt", appcast)
        stage = self.step("manifest", "sign-update-manifest.py stage")
        self.assertIn('>> "$GITHUB_OUTPUT"', stage)
        self.assertNotIn("permissions:", self.jobs["manifest"])


class Evaluator(unittest.TestCase):
    """The model above agrees with GitHub where the workflow depends on it."""

    def test_operators_follow_github(self):
        contexts = {"github": {"event_name": "workflow_dispatch"}, "inputs": {"rehearsal": True}, "secrets": {"A": "value"}}
        cases = {
            "true && 'yes' || 'no'": "yes", "false && 'yes' || 'no'": "no", "'' || 'fallback'": "fallback",
            "null && 'x'": None, "!null": True, "!'text'": False, "'a' == 'A'": True, "1 == '1'": True,
            "null == ''": True, "secrets.A != ''": True, "secrets.MISSING != ''": False, "secrets.MISSING": None,
            "inputs.rehearsal && secrets.A": "value", "!(inputs.rehearsal) && secrets.A || ''": "",
            "!inputs.rehearsal && secrets.A != ''": False, "(github.event_name == 'push') || inputs.rehearsal": True,
            "format('rehearsal-{0}', 7)": "rehearsal-7", "startsWith('refs/tags/v1', 'refs/tags/v')": True,
            "'it''s'": "it's",
        }
        for text, expected in cases.items():
            with self.subTest(text):
                self.assertEqual(evaluate(text, contexts), expected)
                self.assertIs(type(evaluate(text, contexts)), type(expected))

    def test_what_it_does_not_model_is_an_error_not_a_guess(self):
        for text in ("toJSON(secrets)", "secrets['A']", "secrets.*", "contains(secrets.A, 'x')", "secrets.A &", "(secrets.A"):
            with self.subTest(text):
                with self.assertRaises(ValueError):
                    evaluate(text, {"secrets": {"A": "value"}})


class Plan(unittest.TestCase):
    def plan(self, event, ref, platforms="android-desktop", rehearsal="false", **environment):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            output.write_text("")
            (Path(directory) / "Cargo.toml").write_text('[workspace.package]\nversion="9.8.7"\n')
            (Path(directory) / "CHANGELOG.md").write_text('## [9.8.7] - 2026-01-01\n\n- Synthetic change.\n')
            result = subprocess.run(
                [sys.executable, str(PLAN)], cwd=directory, capture_output=True, text=True,
                env={"PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output), "EVENT_NAME": event, "REF": ref,
                     "PLATFORMS": platforms, "REHEARSAL": rehearsal, **environment})
            written = dict(line.split("=", 1) for line in output.read_text().splitlines())
        return result, {name: [entry["platform"] for entry in json.loads(value)["include"]] for name, value in written.items()}

    def assert_refused(self, result, outputs, message):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertEqual(outputs, {}, "a refused run must not hand a matrix to the build jobs")

    def test_a_tag_push_packages_android_and_desktop(self):
        result, outputs = self.plan("push", "refs/tags/v9.8.7")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(outputs, {"desktop_matrix": ["linux", "macos"], "signing_matrix": ["android", "macos"]})
        self.assertIn("with the release credentials", result.stdout)

    def test_a_rehearsal_packages_the_complete_default_matrix_from_any_branch(self):
        for ref in ("refs/heads/synthetic-branch", "refs/heads/master"):
            with self.subTest(ref):
                result, outputs = self.plan("workflow_dispatch", ref, rehearsal="true")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(outputs, {"desktop_matrix": ["linux", "macos"], "signing_matrix": ["android", "macos"]})
                self.assertIn("no release credentials", result.stdout)

    def test_a_rehearsal_with_ios_is_refused_before_anything_is_built(self):
        result, outputs = self.plan("workflow_dispatch", "refs/heads/synthetic-branch", "all", "true")
        self.assert_refused(result, outputs, "A rehearsal cannot include iOS")
        self.assertIn("provisioning profile", result.stderr)
        self.assertIn("platforms=android-desktop", result.stderr)

    def test_a_partial_rehearsal_is_refused(self):
        for platforms in ("android", "desktop"):
            with self.subTest(platforms):
                result, outputs = self.plan("workflow_dispatch", "refs/heads/master", platforms, "true")
                self.assert_refused(result, outputs, "requires the complete Android and desktop matrix")

    def test_a_manual_run_with_the_release_credentials_only_runs_on_master(self):
        for ref in ("refs/heads/synthetic-branch", "refs/tags/v9.8.7", "refs/heads/master-2", ""):
            with self.subTest(ref):
                result, outputs = self.plan("workflow_dispatch", ref)
                self.assert_refused(result, outputs, "only runs on master")

    def test_a_manual_run_on_master_keeps_every_selection_and_ios_signing(self):
        expected = {
            "android-desktop": (["linux", "macos"], ["android", "macos"]),
            "android": ([], ["android"]),
            "desktop": (["linux", "macos"], ["macos"]),
            "all": (["linux", "macos", "ios"], ["android", "macos", "ios"]),
        }
        for platforms, (matrix, signing) in expected.items():
            with self.subTest(platforms):
                result, outputs = self.plan("workflow_dispatch", "refs/heads/master", platforms)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(outputs, {"desktop_matrix": matrix, "signing_matrix": signing})

    def test_a_push_is_never_a_rehearsal_or_a_branch(self):
        result, outputs = self.plan("push", "refs/tags/v9.8.7", rehearsal="true")
        self.assert_refused(result, outputs, "always a real Android and desktop release")
        result, outputs = self.plan("push", "refs/heads/master")
        self.assert_refused(result, outputs, "must be a v* tag")
        result, outputs = self.plan("push", "refs/tags/rehearsal-1001")
        self.assert_refused(result, outputs, "must be a v* tag")

    def test_anything_unclear_is_refused(self):
        cases = [
            (("pull_request", "refs/pull/7/merge"), {}, "does not run on"),
            (("", "refs/heads/master"), {}, "does not run on"),
            (("workflow_dispatch", "refs/heads/master", "android-desktop", "True"), {}, "REHEARSAL must be true or false"),
            (("workflow_dispatch", "refs/heads/master", "android-desktop", ""), {}, "REHEARSAL must be true or false"),
            (("workflow_dispatch", "refs/heads/master", "everything"), {}, "unknown platform selection"),
            (("workflow_dispatch", "refs/heads/master", ""), {}, "unknown platform selection"),
            (("workflow_dispatch", "refs/heads/master", "android-desktop", "false"),
             {"REQUIRE_PUBLISH_APPROVAL": "True"}, "REQUIRE_PUBLISH_APPROVAL must be true or false"),
            (("workflow_dispatch", "refs/heads/master", "android-desktop", "false"),
             {"REQUIRE_PUBLISH_APPROVAL": ""}, "REQUIRE_PUBLISH_APPROVAL must be true or false"),
        ]
        for arguments, environment, message in cases:
            with self.subTest(arguments=arguments, environment=environment):
                result, outputs = self.plan(*arguments, **environment)
                self.assert_refused(result, outputs, message)

    def test_publish_approval_requires_a_valid_promotion(self):
        result, outputs = self.plan(
            "workflow_dispatch", "refs/heads/master", "android-desktop", "false",
            PROMOTE_TAG="v9.8.7", VALIDATION_RUN="17", REQUIRE_PUBLISH_APPROVAL="true",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(outputs, {"desktop_matrix": ["linux", "macos"], "signing_matrix": ["android", "macos"]})
        refused = [
            (("workflow_dispatch", "refs/heads/master", "android-desktop", "false"),
             {"REQUIRE_PUBLISH_APPROVAL": "true"}, "requires a publishable promotion"),
            (("workflow_dispatch", "refs/heads/master", "android-desktop", "true"),
             {"REQUIRE_PUBLISH_APPROVAL": "true"}, "cannot be combined with rehearsal"),
            (("workflow_dispatch", "refs/heads/synthetic-branch", "android-desktop", "true"),
             {"REQUIRE_PUBLISH_APPROVAL": "true"}, "cannot be combined with rehearsal"),
            (("push", "refs/tags/v9.8.7", "android-desktop", "false"),
             {"REQUIRE_PUBLISH_APPROVAL": "true"}, "only valid on a manual promotion"),
        ]
        for arguments, environment, message in refused:
            with self.subTest(arguments=arguments, environment=environment):
                result, outputs = self.plan(*arguments, **environment)
                self.assert_refused(result, outputs, message)


class NativeDependencyWorkflow(unittest.TestCase):
    def test_branch_candidates_cannot_publish(self):
        native = jobs(ROOT / ".github/workflows/mpv-runtime.yml")
        publishers = {name: block for name, block in native.items()
                      if re.search(r"^      contents: write$", block, re.M)}
        expected = {"windows": "publish", "linux": "linux-publish", "macos": "macos-publish", "ios": "ios-publish"}
        self.assertEqual(set(publishers), set(expected.values()))
        guard = re.search(r"^        if: (.+)$", native["guard"], re.M)[1]
        self.assertIn("exit 1", native["guard"])
        for ref in ("refs/heads/master", "refs/heads/synthetic-branch"):
            for publish in (False, True):
                for platform in expected:
                    with self.subTest(ref=ref, publish=publish, platform=platform):
                        context = {"github": {"ref": ref},
                                   "inputs": {"platform": platform, "publish": publish}}
                        refused = evaluate(guard, context)
                        self.assertEqual(refused, publish and ref != "refs/heads/master")
                        scheduled = {name for name, block in publishers.items()
                                     if not refused and evaluate(re.search(r"^    if: (.+)$", block, re.M)[1], context)}
                        self.assertEqual(scheduled,
                                         {expected[platform]} if publish and not refused else set())


class NativePinsPublished(unittest.TestCase):
    def test_a_release_requires_public_native_pins_before_it_selects_or_builds(self):
        plan = jobs()["plan"]
        check = plan.index("run: python3 tools/ci/native-pins-published.py\n")
        self.assertLess(check, plan.index("name: Select and verify an exact trusted candidate"))
        # Every pin, unconditionally: no base commit and no `if`.
        step = plan[plan.rindex("- name:", 0, check):check]
        self.assertNotIn("if:", step)

    def test_validation_checks_them_outside_ordinary_pull_requests(self):
        helpers = jobs(ROOT / ".github/workflows/validation.yml")["helpers"]
        step = helpers[helpers.index("- name: Require every native pin to be published"):]
        self.assertIn("github.event_name != 'pull_request' && github.event_name != 'merge_group'", step)
        self.assertIn("fromJSON(needs.plan.outputs.plan).version_only == true", step)
        self.assertIn('native-pins-published.py --unchanged-since "$BEFORE"', step)
        self.assertIn("            python3 tools/ci/native-pins-published.py\n", step)


class NativePromotionWorkflow(unittest.TestCase):
    def test_promotion_only_runs_after_a_master_push(self):
        workflow = ROOT / ".github/workflows/promote-native.yml"
        native = jobs(workflow)
        self.assertEqual(set(native), {"promote", "report"})
        condition = re.search(r"^    if: (.+)$", native["promote"], re.M)[1]
        report = re.search(r"^    if: (.+)$", native["report"], re.M)[1]
        for event in ("push", "pull_request", "workflow_dispatch", "pull_request_target"):
            for ref in ("refs/heads/master", "refs/heads/synthetic", "refs/pull/56/merge"):
                with self.subTest(event=event, ref=ref):
                    context = {"github": {"event_name": event, "ref": ref}}
                    self.assertEqual(bool(evaluate(condition, context)), event == "push" and ref == "refs/heads/master")
                    # A promotion that ran reports its result; a skipped or cancelled one does not.
                    for result in ("success", "failure", "skipped", "cancelled"):
                        context["needs"] = {"promote": {"result": result}}
                        self.assertEqual(bool(evaluate(report, context)),
                                         event == "push" and ref == "refs/heads/master" and result in ("success", "failure"))
        self.assertIn("python3 tools/ci/promote-native-candidates.py --publish", native["promote"])
        self.assertIn("persist-credentials: false", native["promote"])
        # Promotion ends by checking what packaging will fetch, anonymously.
        self.assertIn("python3 tools/ci/native-pins-published.py", native["promote"])
        # The reporter can write issues and nothing else; it runs no repository code.
        self.assertIn("    needs: promote\n", native["report"])
        self.assertEqual(re.findall(r"^      ([a-z-]+): (read|write)$", native["report"], re.M), [("issues", "write")])
        self.assertNotIn("actions/checkout", native["report"])


if __name__ == "__main__":
    unittest.main()
