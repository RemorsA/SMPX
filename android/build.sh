#!/bin/bash
# Сборка APK без Gradle и Android Studio:
#   библиотека Rust (cargo, компоновщик NDK) -> мост к системе на Java (javac, d8) -> манифест,
#   значки (aapt2) -> classes.dex и .so в APK -> выравнивание (zipalign, страницы 16 КБ)
#   -> подпись (apksigner): ключом SMPX, а если его нет - отладочным.
#
#   android/build.sh            собрать target/android/smpx.apk
#   android/build.sh --install  и поставить на подключённый телефон (adb install -r)
#   --debuggable                для тестов: android:debuggable, adb пускает run-as к файлам
#                               приложения (настройки, логи); без него - обычная сборка
#
# Нужны: Android SDK в $ANDROID_HOME (по умолчанию ~/Android/Sdk) с platforms;android-36,
# build-tools;37.0.0 и ndk;30.0.16248370; цель rustup aarch64-linux-android; JDK (javac - для
# своего моста android/java и Java-помощника Slint); rsvg-convert и python3.
#
# Ключ подписи скрипт не создаёт. Ключ SMPX - $SMPX_KEYSTORE (по умолчанию ~/.android/smpx-release.jks,
# псевдоним $SMPX_KEY_ALIAS, по умолчанию smpx); пароль - из файла $SMPX_KEYSTORE_PASS (по умолчанию
# ~/.android/smpx-release.pass), нет файла - apksigner спросит его в терминале. Нет ключа SMPX -
# отладочный $ANDROID_DEBUG_KEYSTORE (по умолчанию ~/.android/debug.keystore): такой APK - только на
# свой телефон, поверх версии, подписанной ключом SMPX, он не встанет.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
install=false
debug_mode=()
for arg in "$@"; do
    case $arg in
        --install) install=true ;;
        --debuggable) debug_mode=(--debug-mode) ;;
        *) echo "неизвестный ключ: $arg" >&2; exit 1 ;;
    esac
done

SDK=${ANDROID_HOME:-$HOME/Android/Sdk}
NDK=${ANDROID_NDK_ROOT:-$SDK/ndk/30.0.16248370}
BUILD_TOOLS=$SDK/build-tools/37.0.0
PLATFORM=$SDK/platforms/android-36
RELEASE_KEYSTORE=${SMPX_KEYSTORE:-$HOME/.android/smpx-release.jks}
RELEASE_ALIAS=${SMPX_KEY_ALIAS:-smpx}
RELEASE_PASS=${SMPX_KEYSTORE_PASS:-$HOME/.android/smpx-release.pass}
DEBUG_KEYSTORE=${ANDROID_DEBUG_KEYSTORE:-$HOME/.android/debug.keystore}
# 30 (Android 11): раньше нет «Доступа ко всем файлам» (MANAGE_EXTERNAL_STORAGE).
MIN_SDK=30
TARGET_SDK=36
TARGET=aarch64-linux-android
LIB=libsmpx_android.so
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
# versionCode растёт с версией (1.2.3 -> 10203): поверх версии с большим кодом Android не ставит.
IFS=. read -r v_major v_minor v_patch <<< "${VERSION%%-*}"
VERSION_CODE=$((v_major * 10000 + v_minor * 100 + v_patch))

for need in "$NDK" "$BUILD_TOOLS" "$PLATFORM/android.jar"; do
    [ -e "$need" ] || { echo "нет $need: поставьте пакеты SDK (см. шапку скрипта)" >&2; exit 1; }
done

# 1. Библиотека. Компилятор и компоновщик - clang NDK под minSdk; Java-помощник Slint
#    собирается javac против android.jar и d8 из build-tools.
toolchain=$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin
export ANDROID_HOME=$SDK ANDROID_NDK_ROOT=$NDK
export ANDROID_JAR=$PLATFORM/android.jar ANDROID_D8_JAR=$BUILD_TOOLS/lib/d8.jar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$toolchain/$TARGET$MIN_SDK-clang
export CC_aarch64_linux_android=$toolchain/$TARGET$MIN_SDK-clang
export CXX_aarch64_linux_android=$toolchain/$TARGET$MIN_SDK-clang++
export AR_aarch64_linux_android=$toolchain/llvm-ar
cargo build --release --manifest-path "$root/Cargo.toml" -p smpx-android --target $TARGET

# 2. Мост к системе (android/java): .class против android.jar, затем classes.dex.
out=$root/target/android
rm -rf "$out/res" "$out/stage" "$out/classes"
mkdir -p "$out/classes" "$out/stage/lib/arm64-v8a"
javac -source 8 -target 8 -encoding UTF-8 -Xlint:-options -classpath "$PLATFORM/android.jar" \
    -d "$out/classes" "$root"/android/java/io/github/remorsa/smpx/*.java
mapfile -t classes < <(find "$out/classes" -name '*.class')
java -cp "$BUILD_TOOLS/lib/d8.jar" com.android.tools.r8.D8 --release --min-api $MIN_SDK \
    --lib "$PLATFORM/android.jar" --output "$out/stage" "${classes[@]}"

# 3. Манифест и значки: свои ресурсы (android/res) и значок приложения из SVG.
cp -r "$root/android/res" "$out/res"
mkdir -p "$out/res/mipmap-xxxhdpi"
rsvg-convert -w 192 -h 192 "$root/packaging/io.github.remorsa.smpx.svg" -o "$out/res/mipmap-xxxhdpi/ic_launcher.png"
"$BUILD_TOOLS/aapt2" compile --dir "$out/res" -o "$out/res.zip"
"$BUILD_TOOLS/aapt2" link -I "$PLATFORM/android.jar" --manifest "$root/android/AndroidManifest.xml" \
    -R "$out/res.zip" --min-sdk-version $MIN_SDK --target-sdk-version $TARGET_SDK \
    --version-code "$VERSION_CODE" --version-name "$VERSION" "${debug_mode[@]}" -o "$out/unsigned.apk"

# 4. classes.dex и библиотека в APK; .so несжатой (extractNativeLibs="false"), затем
#    выравнивание: .so - по страницам 16 КБ (-P 16), остальное - по 4 байта.
cp "$root/target/$TARGET/release/$LIB" "$out/stage/lib/arm64-v8a/$LIB"
python3 -I - "$out/unsigned.apk" "$out/stage" "lib/arm64-v8a/$LIB" <<'EOF'
import sys, zipfile
apk, stage, name = sys.argv[1:]
with zipfile.ZipFile(apk, "a") as z:
    z.write(f"{stage}/classes.dex", "classes.dex", compress_type=zipfile.ZIP_DEFLATED)
    z.write(f"{stage}/{name}", name, compress_type=zipfile.ZIP_STORED)
EOF
"$BUILD_TOOLS/zipalign" -P 16 -f 4 "$out/unsigned.apk" "$out/aligned.apk"

# 5. Подпись. Ключ SMPX: пароль ключа у хранилища PKCS12 от keytool тот же, apksigner берёт его сам.
#    Отладочный: пароль общеизвестный (android).
if [ -f "$RELEASE_KEYSTORE" ]; then
    sign=(--ks "$RELEASE_KEYSTORE" --ks-key-alias "$RELEASE_ALIAS")
    if [ -f "$RELEASE_PASS" ]; then sign+=(--ks-pass "file:$RELEASE_PASS"); fi
    echo "подпись ключом SMPX: $RELEASE_KEYSTORE"
elif [ -f "$DEBUG_KEYSTORE" ]; then
    sign=(--ks "$DEBUG_KEYSTORE" --ks-pass pass:android --key-pass pass:android)
    echo "подпись отладочным ключом $DEBUG_KEYSTORE: APK только для своего телефона" >&2
else
    echo "нет ключа подписи ($RELEASE_KEYSTORE, $DEBUG_KEYSTORE); собран неподписанный $out/aligned.apk" >&2
    exit 2
fi
"$BUILD_TOOLS/apksigner" sign "${sign[@]}" --out "$out/smpx.apk" "$out/aligned.apk"
rm -f "$out/unsigned.apk" "$out/aligned.apk" "$out/smpx.apk.idsig"
ls -l "$out/smpx.apk"

if $install; then
    adb install -r "$out/smpx.apk"
fi
