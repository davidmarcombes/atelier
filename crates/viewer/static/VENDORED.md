# Vendored front-end files

These files are embedded in the `atelier-view` binary with `include_bytes!`.
The viewer never fetches anything from the internet. Don't edit them; replace
them with a new upstream release and update this table.

| File | Upstream | Version | License | sha256 |
|------|----------|---------|---------|--------|
| `htmx.min.js` | npm `htmx.org`, `dist/htmx.min.js` | 2.0.11 | 0BSD | `d6fdc75f204e6bdefa99b69bf1e6d4ac69b8a364f77929f45c13476b4000f717` |
| `htmx-ext-sse.min.js` | npm `htmx-ext-sse`, `dist/sse.min.js` | 2.2.4 | 0BSD (© 2023 Alexander Petros) | `98a46496de0c3605fbffdce9167ba427bdd9553184f83f149c261891a92c0136` |

`app.css` is ours, written by hand.

## How they were obtained

1. Download the npm tarballs: `https://registry.npmjs.org/<pkg>/-/<pkg>-<version>.tgz`.
2. Check each tarball's sha512 against the `dist.integrity` value from
   `https://registry.npmjs.org/<pkg>/<version>`.
3. Copy the file out of `package/dist/` and record its sha256 here.

To verify: `sha256sum crates/viewer/static/*.js`.
