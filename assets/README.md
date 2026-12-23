# Bundled assets

- [Tabler UI icons](icons/tabler/README.md): the subset used by the product UI.
- [Catppuccin file icons](icons/catppuccin/README.md): full upstream pack and associations; Files embeds Latte and Mocha.
- [Brand marks](icons/brand/README.md): Morino's launcher mark, shared Apple
  Light/Dark/Tinted `AppIcon.icon` bundle (`icons/morino/platforms/AppIcon.icon`),
  agent artwork for adapted agents, and display-only marks for the other ACP
  registry agents.
- [Hack Nerd Font Mono](fonts/hack-nerd-font-mono/README.md): bundled 1-cell
  monospace Nerd Font (Regular + Bold) embedded on mobile (iOS and Android).
- [Syntax](syntax/README.md): bundled grammars, themes, fixtures, and upstream licenses.

UI icons and production syntax resources are embedded at build time. The Linux
packager installs the Morino launcher mark from this directory. User-imported
syntax resources still live in the app's data directory.
