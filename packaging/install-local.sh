#!/bin/sh
# Сборка из исходников и установка в ~/.local без sudo (бинарник, ярлык, значок) через packaging/install.sh.
#   packaging/install-local.sh            - собрать и установить (поверх прежней)
#   packaging/install-local.sh --uninstall - убрать эти три файла (настройки и данные остаются)
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)

if [ "${1:-}" = "--uninstall" ]; then
    exec "$root/packaging/install.sh" --uninstall
fi

cargo build --release --manifest-path "$root/Cargo.toml"
SMPX_BIN="$root/target/release/smpx"
export SMPX_BIN
exec "$root/packaging/install.sh"
