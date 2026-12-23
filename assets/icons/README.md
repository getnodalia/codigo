# Código app icon

**Figure:** Alan Turing (1912–1954), who in 1936 defined what a program can compute with the machine
that bears his name, and so gave programming its theory.

**Style:** the figure in flat colours, head and shoulders, with skin, hair and clothes each in
their own tones and the features in a layer of ink, on a graphite drafting sheet, between two
luminous braces. Pure vector: no
raster, no gradients. Nodalia icon family: one historical figure per app, one treatment per suite.

**Provenance:** the portrait is the passport photograph of Alan Turing at 16 (1928–1929, possibly by
Arthur Reginald Chaffin; Turing Digital Archive, King's College, Cambridge), in the public domain, on
[Wikimedia Commons](https://commons.wikimedia.org/wiki/File:Alan_Turing_Aged_16.jpg). It was redrawn as
flat tone planes with nodalia-design's `tools/app-icon`.

## Files

| File | What |
|---|---|
| `codigo-portrait-1024.png` | the artwork: full-bleed, 1024 px |
| `codigo.svg` | master: the vector drawing in a 512 rounded tile (radius 112) |
| `codigo-linux.svg` | Colloid's application grid: a 224 tile at 16 on a 256 canvas, soft shadow |
| `codigo-1024.png` | the master on Apple's icon grid (824 px tile, transparent margin); `packaging/macos/package.sh` builds the `.icns` from it |
| `codigo.ico` | Windows: 16–256 px of the full-bleed tile; `apps/codigo/build.rs` embeds it in `codigo.exe` and the MSI uses it for Apps & features |
| `hicolor/<size>x<size>/apps/dev.danielmiguelt.Codigo.png`, `hicolor/scalable/…svg` | Linux icon theme (the 256 px one is also the window icon and the logo in the app) |

## Regenerate

From a checkout of [nodalia-design](https://github.com/getnodalia/nodalia-design):

```sh
python3 tools/app-icon/apply.py codigo PATH/TO/codigo --old PATH/TO/codigo/assets/icons/codigo-1024.png
```

It writes every file above again, each in its own format, size and grid.
