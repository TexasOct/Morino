# Pi Markdown parser bundle

`lezer-markdown.mjs` is a standalone ESM bundle for the Pi terminal adapter.
Pi does not expose its tokenizer to extensions. Morino materializes its
extension outside the Pi package tree, so the bundle avoids package lookup
or npm installation at launch. Source offsets let the transformer edit only
link destinations.

The bundle contains MIT-licensed [@lezer/markdown 1.8.1](https://www.npmjs.com/package/@lezer/markdown/v/1.8.1),
[@lezer/common 1.5.5](https://www.npmjs.com/package/@lezer/common/v/1.5.5) and
[@lezer/highlight 1.2.3](https://www.npmjs.com/package/@lezer/highlight/v/1.2.3).
The upstream notices are alongside it (common and highlight have identical
license files) and included in Morino’s distribution notices.

To regenerate in a clean temporary directory with Node and npm:

```sh
npm install --no-fund --no-audit --ignore-scripts --save-exact \
  @lezer/markdown@1.8.1 @lezer/common@1.5.5 @lezer/highlight@1.2.3 esbuild@0.25.12
printf '%s\n' 'export {parser, GFM} from "@lezer/markdown";' > lezer-entry.mjs
node_modules/.bin/esbuild lezer-entry.mjs --bundle --format=esm --minify \
  --legal-comments=inline --outfile=lezer-markdown.mjs
```

Copy the generated bundle and upstream notices into this directory.
Bundle SHA-256: `75ae9e059d30cda0cb8118b3e6b77108ca41604ccfdfd97c6b318479b5a6c95d`.
