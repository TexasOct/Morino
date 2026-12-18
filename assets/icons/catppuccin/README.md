# Catppuccin file and folder icons

The complete SVG pack and theme manifest are from [Catppuccin Icons for Zed](https://github.com/catppuccin/zed-icons/tree/f695ec0d81d53d6776471c3d3cad702cf11670e3), pinned at `f695ec0d81d53d6776471c3d3cad702cf11670e3`. See [MIT license](LICENSE).

The repository keeps all eight upstream variants (5,248 SVGs) under [icons/](icons/),
with the original [theme manifest](icon_themes/catppuccin-icons.json). The Files
pane embeds the full color Latte and Mocha sets at build time; the other variants
are not embedded or selectable. No network or project-local theme data is used
at runtime.

[ui-kit/build.rs](../../../ui/kit/build.rs) checks that both active themes
have the same file and folder associations and writes a sorted lookup table.
The [shared file icon selector](../../../ui/kit/src/file_icons.rs) matches
full filenames before compound extensions and then the leading stem. Named
folders have separate collapsed and expanded icons. Files and folders without
a match use the pack's default icons. The Files tree and file tabs share the
file icon selector; links and status rows still use [Tabler](../tabler/README.md).

To update the pack, replace `icons/`, `icon_themes/`, and `LICENSE` from the same
upstream revision, update the pin here, and rerun the `octarium-ui-files` tests.
