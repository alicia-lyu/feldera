#!/bin/sh
set -eu
cd "$(dirname "$0")"
mkdir -p build
latexmk -pdf -outdir=build -jobname=scan-session \
    -interaction=nonstopmode -halt-on-error main.tex
latexmk -pdf -outdir=build -jobname=scan-session-notes \
    -interaction=nonstopmode -halt-on-error notes.tex

# Fail on clipped TeX content and on a page count that differs from the slide count:
# the deck has no overlays, so each slide is one page.
python3 - <<'PYTHON'
from pathlib import Path
import re

for name in ("scan-session", "scan-session-notes"):
    log = Path(f"build/{name}.log").read_text()
    if "Overfull" in log:
        raise SystemExit(f"Overflow in build/{name}.log")
    pages = re.search(r"Output written on .*?\((\d+) pages", log, re.DOTALL)
    if pages is None or int(pages.group(1)) != 15:
        raise SystemExit(f"Expected 15 rendered pages in {name}")
print("Both PDFs: 15 rendered pages, no TeX overflow")
PYTHON
