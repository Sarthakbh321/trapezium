"""Regenerate the binary input fixtures of the workload corpus.

    uv run --no-project --with openpyxl --with reportlab python tests/workloads/make_fixtures.py

Outputs are deterministic (fixed timestamps), so rerunning leaves git clean.
"""

import io
import struct
import tarfile
import zipfile
import zlib
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).parent
EPOCH = (2026, 1, 1, 0, 0, 0)


def out(rel: str) -> Path:
    path = HERE / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    return path


def png(width: int, height: int) -> bytes:
    """An RGB PNG of colour blocks, with the standard library only."""

    def chunk(kind: bytes, data: bytes) -> bytes:
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    rows = b"".join(
        b"\x00" + bytes(v for x in range(width) for v in (x // 40 * 30, y // 40 * 40, 128))
        for y in range(height)
    )
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def archive_zip() -> None:
    with zipfile.ZipFile(out("file-processing/zip-inspect/files/export.zip"), "w") as z:
        for name, text in [
            ("export/README.txt", "Quarterly export\n"),
            ("export/orders.csv", "id,total\n1,19.99\n2,5.00\n3,42.50\n"),
            ("export/notes/todo.md", "- reconcile refunds\n"),
        ]:
            info = zipfile.ZipInfo(name, date_time=EPOCH)
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, text)


def archive_tar() -> None:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz", format=tarfile.PAX_FORMAT) as t:
        for name, text in [
            ("logs/app-1.log", "INFO start\nERROR db timeout\nINFO done\n"),
            ("logs/app-2.log", "INFO start\nERROR disk full\nERROR db timeout\n"),
        ]:
            data = text.encode()
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mtime = int(datetime(*EPOCH).timestamp())
            t.addfile(info, io.BytesIO(data))
    # gzip stores a timestamp too: zero it so the bytes are stable.
    raw = bytearray(buf.getvalue())
    raw[4:8] = b"\x00\x00\x00\x00"
    out("file-processing/tar-extract/files/logs.tar.gz").write_bytes(bytes(raw))


def workbook() -> None:
    from openpyxl import Workbook

    wb = Workbook()
    ws = wb.active
    assert ws is not None
    ws.title = "Q1"
    ws.append(["month", "revenue", "costs"])
    for row in [("Jan", 1200, 800), ("Feb", 1500, 900), ("Mar", 1700, 1000)]:
        ws.append(row)
    wb.create_sheet("Notes").append(["Figures in EUR"])
    wb.properties.created = wb.properties.modified = datetime(*EPOCH)
    wb.save(out("file-processing/xlsx-read/files/q1.xlsx"))


def invoice() -> None:
    from reportlab.lib.pagesizes import A4
    from reportlab.pdfgen import canvas

    path = out("file-processing/pdf-extract-text/files/invoice.pdf")
    c = canvas.Canvas(str(path), A4, invariant=1)
    for page, lines in enumerate(
        [
            ["INVOICE 2026-0042", "Bill to: Example Ltd", "Widgets x 12: 30.00"],
            ["Gadgets x 3: 30.00", "TOTAL DUE: 60.00 EUR"],
        ]
    ):
        for i, line in enumerate(lines):
            c.drawString(72, 760 - i * 20, line)
        if page == 0:
            c.showPage()
    c.save()


def main() -> None:
    archive_zip()
    archive_tar()
    workbook()
    invoice()
    out("file-processing/image-thumbnail/files/photo.png").write_bytes(png(320, 240))


if __name__ == "__main__":
    main()
