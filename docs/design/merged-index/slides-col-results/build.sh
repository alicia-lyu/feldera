#!/bin/sh
set -eu
cd "$(dirname "$0")"
mkdir -p build
latexmk -pdf -outdir=build -jobname=col-results \
    -interaction=nonstopmode -halt-on-error main.tex
latexmk -pdf -outdir=build -jobname=col-results-notes \
    -interaction=nonstopmode -halt-on-error notes.tex

# Fail on clipped TeX content and on a page count other than the deck's: 21 slides, one page
# each, plus five pages for slide 9's reveals and one for slide 11's (the only overlays).
python3 - <<'PYTHON'
from pathlib import Path
import re

for name in ("col-results", "col-results-notes"):
    log = Path(f"build/{name}.log").read_text()
    if "Overfull" in log:
        raise SystemExit(f"Overflow in build/{name}.log")
    pages = re.search(r"Output written on .*?\((\d+) pages", log, re.DOTALL)
    if pages is None or int(pages.group(1)) != 27:
        raise SystemExit(f"Expected 27 rendered pages in {name}")
print("Both PDFs: 27 rendered pages, no TeX overflow")
PYTHON
