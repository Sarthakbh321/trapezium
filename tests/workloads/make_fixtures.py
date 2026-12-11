"""Regenerate the binary input fixtures of the workload corpus.

    uv run --no-project --with openpyxl --with reportlab python tests/workloads/make_fixtures.py

Outputs are deterministic (fixed timestamps), so rerunning leaves git clean.
"""

import gzip
import io
import re
import struct
import tarfile
import zipfile
import zlib
from datetime import datetime
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from openpyxl import Workbook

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
        b"\x00"
        + bytes(v for x in range(width) for v in (x // 40 * 30 % 256, y // 40 * 40 % 256, 128))
        for y in range(height)
    )
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def save_workbook(wb: "Workbook", path: Path) -> None:
    """Save a workbook with fixed timestamps: openpyxl stamps each zip entry, and the `modified`
    property, with the time of saving."""
    buf = io.BytesIO()
    wb.save(buf)
    fixed = datetime(*EPOCH).strftime("%Y-%m-%dT%H:%M:%SZ")
    with zipfile.ZipFile(io.BytesIO(buf.getvalue())) as src, zipfile.ZipFile(path, "w") as dst:
        for item in src.infolist():
            data = src.read(item)
            if item.filename == "docProps/core.xml":
                data = re.sub(rb"(<dcterms:modified[^>]*>)[^<]*", rb"\g<1>" + fixed.encode(), data)
            info = zipfile.ZipInfo(item.filename, date_time=EPOCH)
            info.compress_type = zipfile.ZIP_DEFLATED
            dst.writestr(info, data)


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
    save_workbook(wb, out("file-processing/xlsx-read/files/q1.xlsx"))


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


def incident_bundle() -> None:
    """Gzipped app logs inside a tar.gz (as an incident bundle arrives), plus an access log."""

    def app_log(lines: list[tuple[str, str, str]]) -> bytes:
        text = "".join(
            f"2026-03-01T10:{m}Z {level} {code} request_id=r{i}\n"
            for i, (m, level, code) in enumerate(lines)
        )
        return gzip.compress(text.encode(), mtime=0)

    files = {
        "incident/api-1.log.gz": app_log(
            [
                ("00:01", "INFO", "ok"),
                ("00:05", "ERROR", "db_timeout"),
                ("01:10", "ERROR", "upstream_502"),
                ("01:12", "INFO", "ok"),
                ("02:00", "ERROR", "db_timeout"),
                ("02:30", "WARN", "slow_query"),
            ]
        ),
        "incident/api-2.log.gz": app_log(
            [
                ("03:00", "ERROR", "db_timeout"),
                ("03:02", "ERROR", "disk_full"),
                ("03:04", "INFO", "ok"),
                ("03:09", "ERROR", "db_timeout"),
                ("04:00", "ERROR", "upstream_502"),
            ]
        ),
        "incident/access.log": "".join(
            f"10.0.0.{i % 4 + 1} - - [01/Mar/2026:10:{i:02d}:00 +0000] "
            f'"{method} {path} HTTP/1.1" {status} {ms}ms\n'
            for i, (method, path, status, ms) in enumerate(
                [
                    ("GET", "/api/cart", 200, 120),
                    ("POST", "/api/checkout", 200, 1450),
                    ("GET", "/api/search", 200, 300),
                    ("POST", "/api/checkout", 502, 3000),
                    ("GET", "/api/cart", 200, 90),
                    ("GET", "/api/search", 200, 1100),
                    ("POST", "/api/checkout", 504, 5000),
                    ("GET", "/health", 200, 2),
                    ("GET", "/api/cart", 500, 40),
                    ("GET", "/api/search", 200, 250),
                    ("POST", "/api/checkout", 200, 800),
                    ("GET", "/api/cart", 200, 110),
                ]
            )
        ).encode(),
    }
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz", format=tarfile.PAX_FORMAT) as t:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mtime = int(datetime(*EPOCH).timestamp())
            t.addfile(info, io.BytesIO(data))
    raw = bytearray(buf.getvalue())
    raw[4:8] = b"\x00\x00\x00\x00"
    out("file-processing/incident-log-triage/files/incident.tar.gz").write_bytes(bytes(raw))


def sales_workbook() -> None:
    from openpyxl import Workbook

    wb = Workbook()
    ws = wb.active
    assert ws is not None
    ws.title = "Monthly"
    ws.append(["month", "north", "south", "west"])
    for m in range(1, 13):
        ws.append([m, 1000 + 50 * m, 800 + 30 * m + (m % 3) * 20, 600 + 70 * m])
    wb.create_sheet("Notes").append(["Revenue in EUR, from the finance export"])
    wb.properties.created = wb.properties.modified = datetime(*EPOCH)
    save_workbook(wb, out("document-generation/quarterly-deck/files/sales_2026.xlsx"))


def board_pack() -> None:
    """Three short PDFs to merge: a cover, a two-page body and an appendix."""
    from reportlab.lib.pagesizes import A4
    from reportlab.pdfgen import canvas

    for name, pages in [
        ("cover", [["Board pack 2026", "Prepared for the March meeting"]]),
        (
            "body",
            [["Summary", "Revenue grew 12% year on year."], ["Results", "All regions beat plan."]],
        ),
        ("appendix", [["Appendix A", "Methodology and sources"]]),
    ]:
        c = canvas.Canvas(
            str(out(f"document-generation/pdf-merge-number/files/{name}.pdf")), A4, invariant=1
        )
        for lines in pages:
            for i, line in enumerate(lines):
                c.drawString(72, 760 - i * 20, line)
            c.showPage()
        c.save()


def main() -> None:
    archive_zip()
    archive_tar()
    workbook()
    invoice()
    out("file-processing/image-thumbnail/files/photo.png").write_bytes(png(320, 240))
    incident_bundle()
    sales_workbook()
    board_pack()
    for name, size in [("beach", (320, 240)), ("city", (240, 320)), ("forest", (300, 300))]:
        out(f"file-processing/image-batch/files/{name}.png").write_bytes(png(*size))


if __name__ == "__main__":
    main()
