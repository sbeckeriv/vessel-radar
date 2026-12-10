#!/bin/sh
# Builds the static ARM curl the Kindle client uses for HTTPS (the Kindle's
# own wget can't do the TLS Cloudflare wants), plus its CA bundle:
#   kindle/extensions/vessel-radar/bin/curl
#   kindle/extensions/vessel-radar/cacert.pem
# Copy both to the Kindle's extensions/vessel-radar/ alongside radar.sh.
#
# Needs git, cmake, python3 and pip: Zig (from PyPI) is the cross compiler,
# with musl for ARM built in, so no ARM toolchain or root is needed. The
# result is fully static, so the Kindle's old libc doesn't matter.
set -eu
CURL_TAG=${CURL_TAG:-curl-8_24_0}
MBEDTLS_TAG=${MBEDTLS_TAG:-v3.6.8}
here=$(cd "$(dirname "$0")" && pwd)
out="$here/extensions/vessel-radar"
work=${WORK:-$(mktemp -d)}
echo "building in $work"

python3 -m pip install -q --user ziglang certifi 2>/dev/null ||
    python3 -m pip install -q --break-system-packages ziglang certifi
mkdir -p "$work/zig"
for t in cc ar ranlib; do
    case $t in
        cc) cmd='cc -target arm-linux-musleabihf -mcpu=cortex_a9' ;;
        *) cmd=$t ;;
    esac
    printf '#!/bin/sh\nexec python3 -m ziglang %s "$@"\n' "$cmd" > "$work/zig/$t"
    chmod +x "$work/zig/$t"
done
cross="-DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR=arm -DCMAKE_C_COMPILER=$work/zig/cc
       -DCMAKE_AR=$work/zig/ar -DCMAKE_RANLIB=$work/zig/ranlib -DCMAKE_BUILD_TYPE=MinSizeRel"

cd "$work"
[ -d mbedtls ] || git clone -q --depth 1 --branch "$MBEDTLS_TAG" --recurse-submodules --shallow-submodules \
    https://github.com/Mbed-TLS/mbedtls mbedtls
# shellcheck disable=SC2086
cmake -S mbedtls -B mbedtls/build $cross -DENABLE_TESTING=OFF -DENABLE_PROGRAMS=OFF \
    -DGEN_FILES=OFF -DUSE_SHARED_MBEDTLS_LIBRARY=OFF -DCMAKE_INSTALL_PREFIX="$work/arm" >/dev/null
cmake --build mbedtls/build -j4 >/dev/null
cmake --install mbedtls/build >/dev/null

[ -d curl ] || git clone -q --depth 1 --branch "$CURL_TAG" https://github.com/curl/curl curl
lib="$work/arm/lib"
# shellcheck disable=SC2086
cmake -S curl -B curl/build $cross -DBUILD_SHARED_LIBS=OFF -DBUILD_STATIC_LIBS=ON \
    -DBUILD_STATIC_CURL=ON -DBUILD_CURL_EXE=ON -DBUILD_TESTING=OFF -DBUILD_LIBCURL_DOCS=OFF \
    -DBUILD_MISC_DOCS=OFF -DENABLE_CURL_MANUAL=OFF -DBUILD_EXAMPLES=OFF \
    -DCURL_USE_MBEDTLS=ON -DCURL_USE_OPENSSL=OFF -DMBEDTLS_INCLUDE_DIR="$work/arm/include" \
    -DMBEDTLS_LIBRARY="$lib/libmbedtls.a" -DMBEDX509_LIBRARY="$lib/libmbedx509.a" \
    -DMBEDCRYPTO_LIBRARY="$lib/libmbedcrypto.a" -DCURL_USE_LIBPSL=OFF -DCURL_USE_LIBSSH2=OFF \
    -DCURL_ZLIB=OFF -DCURL_BROTLI=OFF -DCURL_ZSTD=OFF -DUSE_NGHTTP2=OFF -DUSE_LIBIDN2=OFF \
    -DCURL_DISABLE_LDAP=ON -DCURL_CA_BUNDLE=none -DCURL_CA_PATH=none \
    -DCMAKE_EXE_LINKER_FLAGS=-static >/dev/null
cmake --build curl/build -j4 >/dev/null

mkdir -p "$out/bin"
cp curl/build/src/curl "$out/bin/curl"
cp "$(python3 -c 'import certifi; print(certifi.where())')" "$out/cacert.pem"
file "$out/bin/curl" 2>/dev/null || true
echo "done: $out/bin/curl and $out/cacert.pem"
