# Adaptador AVD nativo

`AvdEndpoint` implementa `slimcore_core::transport::ChannelEndpoint` no Windows. O cliente fornece uma DLL AVD confiável da mesma arquitetura do processo. O carregamento executa código nativo, inclusive das dependências presentes no diretório da DLL. A implementação segue a [fábrica documentada](https://learn.microsoft.com/en-us/windows/win32/termserv/virtualchannelgetinstance) e as interfaces IWTS de `tsvirtualchannels.h`. O gerenciador trata o parâmetro de saída opcional de [CreateListener](https://learn.microsoft.com/en-us/windows/win32/api/tsvirtualchannels/nf-tsvirtualchannels-iwtsvirtualchannelmanager-createlistener) explicitamente.

## Integração

Para a fábrica do IronRDP, use `AvdWorker`, que implementa `ChannelEndpoint + Send`. Ele mantém o plug-in em uma thread MTA própria e encaminha uma operação por vez. Falhas de inicialização chegam a `open`. O exemplo `avd_smoke` usa esse caminho. Com a feature `ironrdp` de `slimcore-core`, uma fábrica por abertura pode ser registrada assim, dado um `PathBuf` absoluto para a DLL confiável.

```rust
let client = slimcore_core::ironrdp::register(client, move || unsafe {
    slimcore_windows::AvdWorker::new(trusted_dll.clone())
});
```

Chame `slimcore_core::ironrdp::poll::<AvdWorker>` periodicamente no loop da sessão para enviar respostas assíncronas. O contrato básico `ChannelEndpoint` expõe o fechamento recebido do peer. Para encaminhar também pedidos de fechamento originados pelo plug-in, o chamador precisa acessar `take_closed` diretamente ou expor esse evento no transporte.

Para uso direto de `AvdEndpoint` sem o proxy, siga o ciclo abaixo.

- Use uma thread COM MTA para carregar, chamar e descartar o endpoint. A fábrica deve devolver um plug-in que registra `com.microsoft.rdc.dvc.cpc.1` durante `Initialize`. O módulo permanece carregado até a saída do processo para preservar o código dos callbacks nativos.
- Encaminhe cada abertura a `open` e cada mensagem remontada pelo DVC a `receive`. Ambos podem provocar escritas. Drene `poll_outbound` até `None`, inclusive em intervalos ociosos. Encaminhe as mensagens completas ao canal indicado. Cada abertura tem uma fila FIFO própria. O adaptador limita a fila a 16 MiB ou 4096 mensagens e devolve `E_OUTOFMEMORY` quando cheia.
- Use `close` ao receber fechamento do peer. Se o plug-in chamar `Close`, escritas posteriores falham imediatamente. O polling entrega escritas pendentes e chama `OnClose` na thread proprietária. Drene `take_closed` para encaminhar os fechamentos locais ao peer antes de reutilizar IDs. Chame `shutdown` para verificar os HRESULTs da finalização.
- O plug-in original recebe os bytes do protocolo, inclusive a negociação de versão. O adaptador não substitui serviços do cliente RDP, instalação de pacotes, o host ou o motor de mídia. `IWTSPluginServiceProvider` está indisponível e `GetConfiguration` retorna `E_NOTIMPL`.

## Verificação no Windows x64

Use o runtime VC++ x64 compatível. Na ausência das dependências `msvcp140.dll`, `vcruntime140.dll` e `vcruntime140_1.dll`, observamos `LoadLibraryExW` falhar com `0x8007007E`. Aponte para uma cópia privada e verifique seu SHA-256 antes de executar.

```powershell
$env:SLIMCORE_AVD_DLL = (Resolve-Path .inputs/MsTeamsPluginAvd.dll).Path
Get-FileHash $env:SLIMCORE_AVD_DLL
cargo test -p slimcore-windows --lib -- --include-ignored
cargo run -p slimcore-windows --example avd_smoke -- $env:SLIMCORE_AVD_DLL
```

O teste nativo de ciclo de vida exige a variável acima e é ignorado por padrão. Para compilar no Arch com o alvo Rust e o linker MinGW x64 instalados, use `cargo test -p slimcore-windows --target x86_64-pc-windows-gnu --no-run` e `cargo build -p slimcore-windows --target x86_64-pc-windows-gnu --example avd_smoke`. Execute os dois binários no Windows com os mesmos argumentos.

O exemplo fixa em código o vetor sintético de Ping e o Pong exato observado antes de VMHello na versão 2026.42.01.9, SHA-256 `370a59efe39c45d61bc0fb99ca02eaa1695b55fcd5438b1317fb699609354d74`. Um ClientLog sobre a ausência de IWTSPluginServiceProvider precedeu a resposta. O teste local exercita abertura, dados, escrita, fechamento, desconexão e término através de COM. Ficam fora do teste o transporte RDP pela rede, VMHello, ClientHello, inicialização do host e chamada Teams.

Ao trocar de versão, confira a exportação e os pontos REA indicados nos comentários, execute novamente os testes e investigue diferenças no envelope e estado do Pong antes de atualizar o vetor.
