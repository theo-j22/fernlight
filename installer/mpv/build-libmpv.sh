#!/bin/bash -e
# Builds libmpv-2.dll for 64-bit Windows under the GNU LGPL 2.1 or later: mpv without its GPL parts, FFmpeg without
# --enable-gpl. It holds what Fernlight needs and nothing else. Made for Ubuntu 24.04 with the packages:
#   mingw-w64 mingw-w64-tools meson nasm ninja-build cmake pkg-config autoconf automake libtool git xz-utils
# "./build-libmpv.sh" uses the archives in "sources" and downloads the missing ones. The result is in "out".
cd "$(dirname "$0")"
top=$PWD; src=$top/sources; work=$top/work; prefix=$work/prefix; host=x86_64-w64-mingw32
mkdir -p "$src" "$work" "$prefix/lib/pkgconfig" "$prefix/include" out

# name, git address, tag or commit
packages="
mpv https://github.com/mpv-player/mpv afd386480c27e8556e9fdef503a9ca82ab754d4f
ffmpeg https://github.com/FFmpeg/FFmpeg n9.1
libplacebo https://github.com/haasn/libplacebo v7.387.0
libass https://github.com/libass/libass 0.17.5
dav1d https://github.com/videolan/dav1d 1.5.5
freetype https://github.com/freetype/freetype VER-2-15-0
harfbuzz https://github.com/harfbuzz/harfbuzz 15.2.0
fribidi https://github.com/fribidi/fribidi v1.0.18
lcms2 https://github.com/mm2/Little-CMS lcms2.20
shaderc https://github.com/google/shaderc v2026.5
spirv-cross https://github.com/KhronosGroup/SPIRV-Cross vulkan-sdk-1.4.370.0
zlib-ng https://github.com/zlib-ng/zlib-ng 2.3.3
libxml2 https://github.com/GNOME/libxml2 v2.15.4
nv-codec-headers https://github.com/FFmpeg/nv-codec-headers n13.1.15.0
win-iconv https://github.com/win-iconv/win-iconv v0.0.10
"
fetch() { # each archive also holds the submodules and what the project's own scripts download
    local name=$1 url=$2 ref=$3
    [ -e "$src/$name-$ref.tar.xz" ] && return 0
    local d=$work/fetch/$name-$ref; rm -rf "$d"; mkdir -p "$d"
    git -C "$d" init -q; git -C "$d" fetch -q --depth 1 "$url" "$ref"; git -C "$d" checkout -q FETCH_HEAD
    [ "$name" = libplacebo ] && git -C "$d" submodule update -q --init --recursive --depth 1
    [ "$name" = shaderc ] && (cd "$d" && python3 utils/git-sync-deps >/dev/null 2>&1 && rm -rf third_party/{abseil_cpp,re2,effcee,googletest})
    git -C "$d" rev-parse HEAD > "$d/COMMIT"
    [ "$name" = shaderc ] && for t in "$d"/third_party/*/.git; do t=$(dirname "$t"); echo "$(basename "$t") $(git -C "$t" rev-parse HEAD)"; done >> "$d/COMMIT"
    find "$d" -name .git -prune -exec rm -rf {} +
    [ "$name" = ffmpeg ] && rm -rf "$d/tests/ref/fate"
    tar -C "$work/fetch" -cJf "$src/$name-$ref.tar.xz" "$name-$ref"; rm -rf "$d"
}
while read -r name url ref; do [ -n "$name" ] && fetch $name $url $ref; done <<<"$packages"
uchardet=$src/uchardet_0.0.8.orig.tar.xz
[ -e "$uchardet" ] || curl -fsSL -o "$uchardet" http://archive.ubuntu.com/ubuntu/pool/main/u/uchardet/uchardet_0.0.8.orig.tar.xz
[ "$1" = fetch ] && exit 0

export CC=$host-gcc-posix CXX=$host-g++-posix AR=$host-gcc-ar-posix RANLIB=$host-gcc-ranlib-posix NM=$host-gcc-nm-posix STRIP=$host-strip
export PKG_CONFIG_LIBDIR=$prefix/lib/pkgconfig PKG_CONFIG_PATH=
unset PKG_CONFIG_SYSROOT_DIR
map="-ffile-prefix-map=$work=." # keeps the folder this was built in out of the result
cat > "$work/cross" <<X
[binaries]
c = '$CC'
cpp = '$CXX'
ar = '$AR'
strip = '$STRIP'
windres = '$host-windres'
dlltool = '$host-dlltool'
pkg-config = 'pkg-config'
nasm = 'nasm'
[built-in options]
buildtype = 'release'
default_library = 'static'
prefix = '$prefix'
libdir = 'lib'
wrap_mode = 'nodownload'
c_args = ['$map']
cpp_args = ['$map']
[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
X
cm=(-GNinja -Wno-dev -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_SYSTEM_PROCESSOR=x86_64 -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF
    -DCMAKE_INSTALL_PREFIX=$prefix -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_FIND_ROOT_PATH=$prefix -DCMAKE_RC_COMPILER=$host-windres
    "-DCMAKE_C_FLAGS=$map" "-DCMAKE_CXX_FLAGS=$map" -DCMAKE_POLICY_VERSION_MINIMUM=3.5)
open() { # unpacks a source and goes to its build folder
    local archive; archive=$(ls "$src/$1"[-_]*.tar.xz)
    rm -rf "$work/$1"; mkdir -p "$work/$1"; tar -C "$work/$1" --strip-components=1 -xf "$archive"
    mkdir -p "$work/$1/_b"; cd "$work/$1/_b"
}
once() { [ -e "$work/done-$1" ] && return 0; echo "=== $1"; local status
    set +e; ( set -e; open "$1"; "b_${1//-/_}" ) > "$work/$1.log" 2>&1; status=$?; set -e
    [ $status = 0 ] || { tail -40 "$work/$1.log"; exit 1; }; touch "$work/done-$1"; }
mes() { meson setup .. --cross-file "$work/cross" "$@"; ninja; ninja install; }
cma() { cmake "$@" "${cm[@]}"; ninja; ninja install; }

b_zlib_ng() { cma .. -DZLIB_COMPAT=ON -DBUILD_TESTING=OFF; [ -e "$prefix/lib/libz.a" ] || cp "$prefix"/lib/libz*static*.a "$prefix/lib/libz.a"; }
b_win_iconv() { cma ..; rm "$prefix/lib/libiconv.dll.a"; } # only the static library stays
b_uchardet() { cma .. -DBUILD_BINARY=OFF -DBUILD_STATIC=ON; }
b_libxml2() { cma .. -DLIBXML2_WITH_{ICONV,LZMA,PYTHON,PROGRAMS,TESTS,ZLIB,MODULES,DOCS}=OFF; }
b_dav1d() { mes -Denable_{tools,tests}=false; }
b_lcms2() { mes -Dtests=disabled -Dutils=false; }
b_freetype() { mes -D{harfbuzz,brotli,bzip2,png}=disabled; }
b_harfbuzz() { mes -D{tests,docs,utilities,glib,gobject,cairo,icu,introspection,freetype,gdi,directwrite}=disabled || mes --reconfigure -D{tests,docs,glib,gobject,cairo,icu,introspection}=disabled; }
b_fribidi() { mes -D{tests,docs,bin}=false; }
b_libass() { mes -D{fontconfig,libunibreak}=disabled -Ddirectwrite=enabled -Dasm=enabled; }
b_nv_codec_headers() { make -C .. PREFIX="$prefix" install; }
b_shaderc() {
    cma .. -DSHADERC_SKIP_{TESTS,EXAMPLES,COPYRIGHT_CHECK}=ON -DSPIRV_SKIP_{TESTS,EXECUTABLES}=ON -DENABLE_GLSLANG_BINARIES=OFF
    cp "$prefix/lib/pkgconfig/shaderc_combined.pc" "$prefix/lib/pkgconfig/shaderc.pc"
    sed -i 's/^Libs:.*/& -lstdc++/' "$prefix/lib/pkgconfig/shaderc.pc"
}
b_spirv_cross() {
    cma .. -DSPIRV_CROSS_SHARED=OFF -DSPIRV_CROSS_STATIC=ON -DSPIRV_CROSS_{CLI,ENABLE_TESTS}=OFF
    cat > "$prefix/lib/pkgconfig/spirv-cross-c-shared.pc" <<X
Name: spirv-cross-c-shared
Description: The static library under the name that mpv and libplacebo look for
Version: 0.68.0
Libs: -L$prefix/lib -lspirv-cross-c -lspirv-cross-cpp -lspirv-cross-reflect -lspirv-cross-msl -lspirv-cross-hlsl -lspirv-cross-glsl -lspirv-cross-util -lspirv-cross-core -lstdc++
Cflags: -I$prefix/include/spirv_cross
X
}
b_libplacebo() { mes -D{demos,tests,vulkan,opengl}=false -D{d3d11,lcms,shaderc}=enabled -Dvulkan=disabled -Dopengl=disabled; }
b_ffmpeg() {
    ../configure --prefix="$prefix" --target-os=mingw32 --arch=x86_64 --enable-cross-compile --cross-prefix=$host- \
        --cc=$CC --cxx=$CXX --ar=$AR --ranlib=$RANLIB --nm=$NM --pkg-config=pkg-config --pkg-config-flags=--static \
        --extra-cflags="$map" --enable-static --disable-{shared,doc,programs,debug,autodetect,vulkan} \
        --enable-{schannel,zlib,libdav1d,libxml2,d3d11va,dxva2,ffnvcodec,nvdec,cuvid,mediafoundation}
    make -j$(nproc); make install
}
b_mpv() {
    # LDFLAGS puts the compiler's own libraries inside the DLL, so it needs nothing beside it.
    local link="-static -static-libgcc -static-libstdc++ -L$prefix/lib"
    meson setup .. --cross-file "$work/cross" --prefer-static "-Dc_link_args=$link" "-Dcpp_link_args=$link" \
        "-Dc_args=$map -I$prefix/include -B$prefix/lib/" "-Dcpp_args=$map -I$prefix/include -B$prefix/lib/" -Ddefault_library=shared -Dgpl=false -Dlibmpv=true -Dcplayer=false \
        -Dbuild-date=false -D{lua,javascript,vulkan,gl,libbluray,dvdnav,cdda,rubberband,libarchive,subrandr,libcurl,amf,zimg,sixel,openal,sdl2-audio,sdl2-video,sdl2-gamepad,vapoursynth,caca,jpeg}=disabled \
        -D{d3d11,d3d-hwaccel,shaderc,spirv-cross,lcms2,iconv,uchardet,wasapi,zlib}=enabled
    ninja libmpv-2.dll; $STRIP libmpv-2.dll -o "$top/out/libmpv-2.dll"; cp meson-info/intro-buildoptions.json "$top/out/"
}
for p in zlib-ng win-iconv uchardet libxml2 dav1d lcms2 freetype harfbuzz fribidi libass nv-codec-headers shaderc spirv-cross libplacebo ffmpeg mpv; do once $p; done
ls -l "$top/out/libmpv-2.dll"
