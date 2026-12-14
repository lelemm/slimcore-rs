# SlimCore para IronRDP

Workspace Rust para o endpoint SlimCore AVD. O port do protocolo e do motor é compartilhado entre Arch Linux e Android. No Windows, um adaptador integra o plugin original ao DVC do IronRDP.

O transporte usa `com.microsoft.rdc.dvc.cpc.1`. A abertura do canal e o handshake, a execução de mídia em cada plataforma e a interoperabilidade com Teams são marcos verificados separadamente.

See the [SlimCore upgrade guide](docs/SLIMCORE-UPGRADES.md) for the pinned analysis profiles and the version comparison workflow.
