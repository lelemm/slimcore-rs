# SlimCore para IronRDP

Workspace Rust para o endpoint SlimCore AVD. O canal do IronRDP é `com.microsoft.rdc.dvc.cpc.1`.

| Crate | Implementação atual |
| --- | --- |
| [slimcore-core](crates/slimcore-core) | Controle por abertura do DVC, codec SCPie, correlação do handshake e integração com IronRDP. O motor portátil depois do handshake ainda precisa ser implementado. |
| [slimcore-arch](crates/slimcore-arch) | Backends PipeWire de saída, microfone e câmera. Teste simultâneo com dispositivos reais. |
| [slimcore-android](crates/slimcore-android) | Backends JNI/Kotlin de saída, microfone e Camera2. Teste no emulador com bloqueio e concessão de permissões. |
| [slimcore-windows](crates/slimcore-windows) | Adaptador IWTS para o plug-in AVD original e proxy para a thread COM. Registrou o DVC e obteve Pong do plug-in real numa VM Windows. |

O workspace requer Rust 1.94 ou superior. Rode as verificações comuns com:

```sh
cargo test --workspace --all-features --locked
```

Os READMEs de cada crate descrevem os testes que usam dispositivos ou alvos específicos. A chamada Teams SlimCore completa ainda não foi validada.

[Comparar versões do SlimCore e atualizar a implementação](docs/SLIMCORE-UPGRADES.md)

## Licença

O código deste repositório está sob a [licença MIT](LICENSE). O plug-in e os
componentes SlimCore originais da Microsoft seguem suas próprias licenças.
