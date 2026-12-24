"""Rebuild assets/ui-*.otf: Noto Sans SC subset to the glyphs used in src/*.rs.
Usage: python tools/subset.py <dir with NotoSansSC-{Light,Regular,Medium}.otf>"""
import pathlib, sys, subprocess
root = pathlib.Path(__file__).resolve().parent.parent
chars = set(chr(c) for c in range(0x20, 0x7F)) | set("·：–—×…")
for f in (root / "src").glob("*.rs"):
    chars |= {c for c in f.read_text(encoding="utf-8") if ord(c) > 0x7F}
text = "".join(sorted(chars))
src = pathlib.Path(sys.argv[1])
for w, out in [("Light", "light"), ("Regular", "regular"), ("Medium", "medium")]:
    subprocess.run([sys.executable, "-m", "fontTools.subset", str(src / f"NotoSansSC-{w}.otf"),
                    f"--text={text}", f"--output-file={root / 'assets' / f'ui-{out}.otf'}",
                    "--layout-features=", "--no-hinting", "--desubroutinize"], check=True)
print(len(chars), "glyphs")
