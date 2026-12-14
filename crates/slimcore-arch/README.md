# PipeWire no Arch Linux

O `PipeWireBackend` implementa `slimcore_core::media::MediaBackend` na sessão PipeWire do usuário. Requer PipeWire 1.0 ou superior, cabeçalhos de desenvolvimento do PipeWire e SPA, pkg-config e libclang para compilar. No Arch, confira os pacotes `pipewire`, `libpipewire`, `pkgconf` e `clang`. O teste usa WirePlumber para as rotas padrão.

Execute `cargo run -p slimcore-arch --example pipewire_smoke` na sessão gráfica. O teste abre a câmera e o microfone, envia silêncio ao dispositivo de saída e descarta localmente as capturas. Confere os padrões anunciados pelo registry e pela metadata, o formato negociado e a chegada simultânea de dados. O número de imagens recebidas mede a entrega observada, que pode variar mesmo com a negociação de 30 fps.

| Fluxo | Formato aceito |
| --- | --- |
| Saída | PCM S16LE 48 kHz estéreo |
| Microfone | PCM S16LE 48 kHz mono |
| Câmera | MJPEG 1280×720 a 30/1 fps, buffers MemFd |

Use `None` para a rota padrão ou o `Device.id` da consulta atual para definir `target.object`. A presença de um nó no registry deixa o acesso como `Unknown` até a abertura real. A descoberta retorna um retrato da sessão. Consulte novamente após mudanças de dispositivo.

Cada abertura aguarda o formato e o primeiro buffer válido em uma thread própria. O descarte do handle encerra a thread e libera o stream. A saída aplica contrapressão e preenche faltas com silêncio. Filas de captura cheias descartam novos buffers. Os timestamps de vídeo usam o relógio monotônico local desde a chegada da primeira imagem. Esta etapa valida mídia local, sem portal de câmera ou transporte de chamada.

Para testar só a câmera com transcodificação local, execute
`cargo run --release --locked -p slimcore-arch --example video_smoke`.
O exemplo verifica 30 quadros MJPEG convertidos para H.264 e decodificados
em RGBA, com dimensões e timestamps conferidos. Descarta todas as imagens
em memória, sem gravação nem envio pela rede.
