# Attribution

Every asset in this repository, with its author, source and licence. Code is `MIT OR Apache-2.0`
(`LICENSE-MIT`, `LICENSE-APACHE`); third-party Rust crates keep their own licences.

| Path | What | Author | Source | Licence |
|---|---|---|---|---|
| `assets/icons/codigo-portrait-1024.png`, `assets/icons/codigo*.svg`, `assets/icons/codigo-1024.png` | App icon artwork: Alan Turing (1912–1954), who defined what a program can compute, drawn in flat vector tones on a graphite drafting sheet between two braces | Nodalia, from his passport photograph at 16 (1928–1929, possibly by Arthur Reginald Chaffin; Turing Digital Archive, King's College, Cambridge) | [Wikimedia Commons](https://commons.wikimedia.org/wiki/File:Alan_Turing_Aged_16.jpg); made with nodalia-design `tools/app-icon` | Portrait: public domain. Artwork: MIT OR Apache-2.0 |
| `assets/icons/hicolor/*/apps/dev.danielmiguelt.Codigo.*`, `assets/icons/codigo.ico` | App icon at each size: Colloid's application grid for Linux, a full-bleed tile for Windows | Nodalia | made from the artwork above with nodalia-design `tools/app-icon` | MIT OR Apache-2.0 |
| `assets/brand/github-mark.png` | The GitHub mark (the Invertocat silhouette), white on transparent, shown tinted beside the GitHub panel, sign-in and menus | Rendered by Nodalia from the Simple Icons path data | [Simple Icons](https://github.com/simple-icons/simple-icons) (`icons/github.svg`) | Simple Icons: CC0-1.0. The mark is a trademark of GitHub, Inc., used only to name the service |
| `assets/brand/gitlab-mark.png` | The GitLab mark (the tanuki silhouette), white on transparent, shown tinted beside the GitLab panel, sign-in and menus | Rendered by Nodalia from the Simple Icons path data | [Simple Icons](https://github.com/simple-icons/simple-icons) (`icons/gitlab.svg`) | Simple Icons: CC0-1.0. The mark is a trademark of GitLab B.V., used only to name the service |
| `assets/brand/languages/*.png` (all except `java.png` and `csharp.png`) | The official logo of each programming language shown beside its files (Rust, Python, JavaScript, TypeScript, React for `.tsx`, JSON, TOML, YAML, Markdown, GNU Bash, C, C++, Go, HTML5, CSS, Sass, Kotlin, Swift, Dart, Scala, Zig, PHP, Ruby, Lua, Elixir, Haskell, OCaml, Perl, R, Docker, CMake), white on transparent, painted in the logo's brand colour | Rendered by Nodalia from the Simple Icons path data (v16.39.0) | [Simple Icons](https://github.com/simple-icons/simple-icons) (`icons/<name>.svg`) | Simple Icons: CC0-1.0. Each logo is a trademark of its owner, used only to name the language |
| `assets/brand/languages/java.png`, `assets/brand/languages/csharp.png` | The Java and C# logos (no longer in Simple Icons), white on transparent, painted in the logo's brand colour | Rendered by Nodalia from the Devicon `plain` artwork | [Devicon](https://github.com/devicons/devicon) (`icons/java/java-plain.svg`, `icons/csharp/csharp-plain.svg`) | Devicon: MIT (`assets/brand/languages/LICENSE-devicon.txt`). Java is a trademark of Oracle and C# of Microsoft, used only to name the language |
| `assets/splash/codigo.jpg` | Loading banner background: portrait of Joseph Marie Jacquard woven in silk on a loom driven by punched cards (1839), detail, 1280 px wide, the weave's colour noise softened. SHA-256 `62c7b7908c60b588e331feade3c7f066c40bae0d096fc817b69b8592ca9acae8` | Didier, Petit et Cie | [The Metropolitan Museum of Art, object 222531](https://www.metmuseum.org/art/collection/search/222531) | CC0-1.0 (The Met Open Access; public domain) |

Interface icons, colours and the window controls are drawn by `nodalia-theme`, from
[nodalia-design](https://github.com/getnodalia/nodalia-design) (MIT). Interface text uses egui's
default fonts (Ubuntu Light, Hack, Noto Emoji and emoji-icon-font, under their own open licences,
inside the `epaint` crate). Characters those fonts lack are drawn with fonts already installed on
the computer, read at run time and never shipped. Syntax grammars come from the `tree-sitter-*`
crates (MIT).
