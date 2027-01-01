#!/usr/bin/env bash
# Produce the optional, per-project offline Rust dependency for this Linux Host.
# Include a compiler, the matching std and a native linker. No registry, Cargo
# home, developer project or network access belongs in this artifact.
set -euo pipefail
out=${1:?output .tgz required}
version=${2:?pinned Rust version required}
host=$(rustc -vV | awk '/^host:/ { print $2 }')
test "$host" = "$(uname -m)-unknown-linux-gnu"
test "$(rustc --version | cut -d' ' -f2)" = "$version"
test "$(cargo --version | cut -d' ' -f2)" = "$version"
sysroot=$(rustc --print sysroot)
root=$(mktemp -d)
chmod 0755 "$root"
trap 'rm -rf "$root"' EXIT

copy_native() {
    local file=$1
    test -f "$file"
    test "${file:0:1}" = /
    install -D -m 0555 "$file" "$root$(realpath -ms "$file")"
}

runtime_deps() {
    local libraries
    libraries=$(ldd "$1")
    if grep -q 'not found' <<< "$libraries"; then
        printf 'unresolved libraries for %s\n' "$1" >&2
        exit 1
    fi
    while read -r lib; do
        [[ "$lib" == "$sysroot"/* ]] || copy_native "$lib"
    done < <(awk '{for (i = 1; i <= NF; i++) if ($i ~ /^\//) print $i}' <<< "$libraries")
}

for binary in cargo rustc rustdoc; do
    install -D -m 0555 "$sysroot/bin/$binary" "$root/opt/rust/bin/$binary"
    runtime_deps "$sysroot/bin/$binary"
done
for lib in "$sysroot"/lib/*.so*; do
    install -D -m 0555 "$lib" "$root/opt/rust/lib/${lib##*/}"
done
target="lib/rustlib/$host"
mkdir -p "$root/opt/rust/$target"
cp -aL "$sysroot/$target/lib" "$root/opt/rust/$target/"
for tool in rust-lld gcc-ld/ld.lld; do
    if test -x "$sysroot/$target/bin/$tool"; then
        install -D -m 0555 "$sysroot/$target/bin/$tool" "$root/opt/rust/$target/bin/$tool"
        runtime_deps "$sysroot/$target/bin/$tool"
    fi
done

for program in /usr/bin/{gcc,as,ld} "$(gcc -print-prog-name=collect2)" "$(gcc -print-prog-name=lto-wrapper)"; do
    copy_native "$program"
    runtime_deps "$program"
done
ln -s gcc "$root/usr/bin/cc"
for object in liblto_plugin.so crt1.o Scrt1.o crti.o crtn.o crtbegin{,S}.o crtend{,S}.o libgcc{.a,_s.so,_s.so.1} \
    libc{.so,.so.6,_nonshared.a} libm.so libm.so.6 lib{dl,pthread,rt,util}.a; do
    copy_native "$(gcc -print-file-name="$object")"
done
# GNU linker scripts reference both /lib and /usr/lib on merged-usr systems.
multiarch=$(gcc -print-multiarch)
for lib in libc.so.6 libm.so.6 libmvec.so.1; do
    if [[ -e "/lib/$multiarch/$lib" ]]; then copy_native "/lib/$multiarch/$lib"; fi
done
printf '%s\n' "$version" > "$root/opt/rust/version"
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -C "$root" -cf - . | gzip -n -1 > "$out"
sha256sum "$out"
