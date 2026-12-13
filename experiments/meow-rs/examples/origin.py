"""Fixed DNS and HTTP replies inside the disposable Linux network namespace."""
import asyncio
from pathlib import Path

interrupt = asyncio.Event()

ADDRESS = "10.73.5.1"
QUESTION = b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x06stream\x04test\0\0\x01\0\x01"
REPLY = QUESTION[:2] + b"\x81\x80\0\x01\0\x01" + QUESTION[8:] + bytes.fromhex(
    "c00c 0001 0001 00000000 0004 0a490501"
)
PLAYLIST = b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n/segment.ts\n#EXT-X-ENDLIST\n"
PACKETS = (b"\x47\x1f\xff\x10" + b"Z" * 184) * 8
FILES = {
    b"/stream.m3u8": ("application/vnd.apple.mpegurl", PLAYLIST),
    b"/segment.ts": ("video/mp2t", PACKETS),
    b"/bytes/4194304": ("application/octet-stream", b"Z" * (4 << 20)),
}


class DNS(asyncio.DatagramProtocol):
    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, data, addr):
        if addr[0] != "10.73.5.2":
            return
        if data == b"fixture-interrupt":
            interrupt.set()
        elif data == QUESTION:
            self.transport.sendto(REPLY, addr)


async def http(reader, writer):
    try:
        if writer.get_extra_info("peername")[0] != "10.73.5.2":
            return
        request = await reader.readuntil(b"\r\n\r\n")
        method, path, _ = request.split(b" ", 2)
        if method == b"GET" and path == b"/bytes/134217728":
            # Keep the transfer incomplete until the client confirms receipt over UDP.
            writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: 134217728\r\n\r\n" + b"Z" * 4096)
            await writer.drain()
            await asyncio.Future()
        if method != b"GET" or path not in FILES:
            return
        kind, body = FILES[path]
        writer.write(
            f"HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {len(body)}\r\n"
            "Connection: close\r\n\r\n".encode()
        )
        writer.write(body)
        await writer.drain()
    finally:
        writer.close()
        await writer.wait_closed()


async def main():
    await asyncio.get_running_loop().create_datagram_endpoint(DNS, local_addr=(ADDRESS, 53))
    async with await asyncio.start_server(http, ADDRESS, 8080) as server:
        Path("origin.ready").touch()
        await interrupt.wait()
        Path("interrupt").touch()
        await server.serve_forever()


asyncio.run(main())
