# Mídia Android

O backend requer API 28 ou superior. Inclua os fontes de `kotlin/` no aplicativo,
declare `android.permission.CAMERA` e `android.permission.RECORD_AUDIO` e preserve
os nomes e métodos usados por JNI se habilitar R8.

```proguard
-keep class org.slimcore.media.** { *; }
```

Crie um `org.slimcore.media.MediaHost(context)` por endpoint. Na UI, use
`requestMissing(activity, code, mic, camera)` em resposta à ação do usuário.
Quando o método devolver `true`, aguarde o resultado e encaminhe cada permissão
e o respectivo booleano a `permissionResult`. Uma recusa vale para essa instância.
O inventário e a abertura consultam as permissões atuais do Android.

Passe o host a `AndroidBackend::new(env, &host)` no JNI. Execute `MediaBackend`
numa thread de mídia enquanto o app estiver em primeiro plano. A abertura de
câmera aguarda callbacks entregues pela thread principal e pela thread de captura.
Ao encerrar a sessão ou sair do primeiro plano, descarte os streams Rust para
liberar os objetos nativos e devolver o foco. A aplicação decide quando reabrir.
Para um exemplo da ponte, consulte `src/smoke.rs` e a Activity de teste.

* Áudio PCM16 mono ou estéreo. Sem seletor, o Android escolhe a rota. Um ID
  explícito configura a preferência via `setPreferredDevice`. A política do SO
  determina a rota efetiva. A saída pede foco transitório e falha ao escrever
  sem foco. A captura usa a fonte de comunicação por voz.
* Câmera Camera2 com tamanho par e faixa fixa de fps inteira anunciada pelo
  dispositivo. Sem ID usa a primeira câmera do inventário. A saída é I420
  na orientação do sensor. A fila mantém apenas o quadro mais recente.
* O inventário é consultado sob demanda. Monitoramento contínuo de rotas,
  retomada automática e integração com um serviço em segundo plano ficam
  a cargo do aplicativo.

## Teste local

Use um emulador dedicado x86_64 com câmeras emuladas, microfone virtual e
tela desbloqueada. Configure `ANDROID_HOME` e `ANDROID_SERIAL` no shell.
O teste foi executado com Android 16 API 36, NDK 27.2.12479018, JDK 21,
Gradle 9.4.1 e cargo-ndk 4.1.2. Execute na raiz do workspace com uma
instalação nova do app.

```sh
rustup target add x86_64-linux-android
cargo test -p slimcore-android
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
export ANDROID_NDK="$ANDROID_NDK_HOME"
export CMAKE_TOOLCHAIN_FILE_x86_64_linux_android="$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake"
export ANDROID_ABI=x86_64 ANDROID_PLATFORM=android-28
cargo ndk --link-libcxx-shared -t x86_64 --platform 28 -o crates/slimcore-android/smoke/build/native \
  build -p slimcore-android --features smoke --release --locked
cd crates/slimcore-android/smoke
gradle assembleDebug
adb install build/outputs/apk/debug/SlimcoreSmoke-debug.apk
adb shell am start -W -n org.slimcore.smoke/.MainActivity
adb logcat -d -s SlimProbe:I
```

Aguarde `PASS blocked` antes de conceder as permissões.

```sh
adb shell pm grant org.slimcore.smoke android.permission.RECORD_AUDIO
adb shell pm grant org.slimcore.smoke android.permission.CAMERA
adb shell am start -W -n org.slimcore.smoke/.MainActivity
adb logcat -s SlimProbe:I
```

A segunda execução deve registrar `PASS` com 9.600 amostras de silêncio
enfileiradas, contagem positiva de amostras lidas a 48 kHz e dois quadros
de 460.800 bytes a 640×480 com timestamps crescentes. O contador `h264_rgba`
deve ser positivo após codificação H.264 e decodificação para RGBA. O APK
inclui `libc++_shared.so` para o OpenH264. A captura é descartada
em memória. O teste cobre a E/S nas APIs Android e não verifica a saída
acústica, o hardware físico, uma sessão DVC ou uma chamada Teams.
