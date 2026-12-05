#!/bin/sh
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
OUT="$ROOT/target/vm"
FS="$OUT/root"
mkdir -p "$FS/bin" "$FS/dev" "$FS/proc" "$FS/sys" "$FS/tmp"

# A static busybox needs nothing else in the initramfs: prefer it when installed (Void: busybox-static installs
# /usr/bin/busybox.static next to the dynamic busybox).
BUSYBOX_BIN=${BUSYBOX:-$(command -v busybox.static 2>/dev/null || command -v busybox 2>/dev/null || echo /usr/bin/busybox)}
if [ ! -f "$BUSYBOX_BIN" ] || [ ! -r "$BUSYBOX_BIN" ]; then
    echo "error: busybox not found at $BUSYBOX_BIN (set BUSYBOX=...)" >&2
    exit 1
fi

# Library directories that are symlinks on the host are symlinks in the initramfs too. The guest has no
# ld.so.cache, so its dynamic loader looks only in its built-in directories: Void's glibc searches /usr/lib64/,
# which there is a link to /usr/lib, where ldd reports the libraries (with real directories the loader finds
# only itself and /init dies with "error while loading shared libraries"). Merged-/usr systems link /lib and
# /lib64 the same way. Links are made relative, so nothing written below the initramfs root leaves it.
# NV_RS_INITRAMFS_HOST_ROOT (tests only) inspects a fixture tree instead of /.
mirror_lib_dir_links() {
    m_root=$1
    m_host=${NV_RS_INITRAMFS_HOST_ROOT:-}
    for m_dir in lib lib64 lib32 usr/lib64 usr/lib32; do
        [ -L "$m_host/$m_dir" ] || continue
        m_target=$(readlink -f "$m_host/$m_dir") || continue
        m_target=${m_target#"$m_host"}
        case "$m_target" in /*) ;; *) continue ;; esac
        [ "$m_target" != "/$m_dir" ] || continue
        m_parent=$(dirname "/$m_dir")
        if [ "$m_parent" = / ]; then
            m_rel=${m_target#/}
        else
            m_rel=$(printf '%s' "$m_parent" | sed 's|/[^/]*|../|g')${m_target#/}
        fi
        if [ -L "$m_root/$m_dir" ] && [ "$(readlink "$m_root/$m_dir")" = "$m_rel" ]; then
            continue
        fi
        mkdir -p "$m_root$m_target" "$m_root$m_parent"
        rm -rf "$m_root/$m_dir"
        ln -s "$m_rel" "$m_root/$m_dir"
    done
}

# Copy the dynamic loader and shared libraries needed by a dynamically linked
# binary (e.g. distro busybox on Arch/CachyOS/Fedora without busybox-static).
# No-op for statically linked / non-dynamic executables; fails closed on ldd
# errors or missing shared libraries before publishing the archive.
stage_elf_deps() {
    bin=$1
    root=$2
    if ! command -v ldd >/dev/null 2>&1; then
        echo "error: ldd is required to stage executable dependencies" >&2
        return 1
    fi
    ldd_rc=0
    ldd_out=$(LC_ALL=C ldd "$bin" 2>&1) || ldd_rc=$?
    case "$ldd_out" in
        *"not found"*)
            echo "error: missing shared library for $bin:" >&2
            printf '%s\n' "$ldd_out" >&2
            return 1
            ;;
        *"not a dynamic executable"*|*"statically linked"*)
            return 0
            ;;
    esac
    if [ "$ldd_rc" -ne 0 ]; then
        echo "error: ldd failed for $bin (exit $ldd_rc):" >&2
        printf '%s\n' "$ldd_out" >&2
        return 1
    fi
    libs=$(printf '%s\n' "$ldd_out" | awk '{
        for (i = 1; i <= NF; i++) {
            if (substr($i, 1, 1) == "/") print $i;
        }
    }' | sort -u)
    [ -z "$libs" ] || mirror_lib_dir_links "$root"
    printf '%s\n' "$libs" | while IFS= read -r lib; do
        [ -n "$lib" ] || continue
        if [ ! -r "$lib" ]; then
            echo "error: unreadable shared library $lib required by $bin" >&2
            exit 1
        fi
        rel=${lib#/}
        mkdir -p "$root/$(dirname "$rel")"
        if [ -L "$lib" ]; then
            real=$(readlink -f "$lib")
            if [ -z "$real" ] || [ ! -r "$real" ]; then
                echo "error: broken symlink $lib required by $bin" >&2
                exit 1
            fi
            cp -L "$real" "$root/$rel"
        else
            cp "$lib" "$root/$rel"
        fi
    done
}

cp "$BUSYBOX_BIN" "$FS/bin/busybox"
stage_elf_deps "$BUSYBOX_BIN" "$FS"
cp "$ROOT/target/vm-module/nv_rs_edu_test.ko" "$FS/test.ko"
cp "$ROOT/target/vm-module/rmapi_user_test" "$FS/rmapi_test"
stage_elf_deps "$FS/rmapi_test" "$FS"

# Kernel image: NV_RS_VMLINUZ if set, else the copy next to the modules (Arch family,
# world-readable), else /boot/vmlinuz-<release> directly if readable, else via sudo.
if [ -n "${NV_RS_VMLINUZ:-}" ]; then cat "$NV_RS_VMLINUZ" > "$OUT/vmlinuz"
elif [ -r "/usr/lib/modules/$(uname -r)/vmlinuz" ]; then cat "/usr/lib/modules/$(uname -r)/vmlinuz" > "$OUT/vmlinuz"
elif [ -r "/boot/vmlinuz-$(uname -r)" ]; then cat "/boot/vmlinuz-$(uname -r)" > "$OUT/vmlinuz"
else sudo -n cat "/boot/vmlinuz-$(uname -r)" > "$OUT/vmlinuz"; fi
if [ ! -e "$FS/dev/console" ]; then sudo -n mknod "$FS/dev/console" c 5 1; fi
cat > "$FS/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
echo NV_RS_VM_START
for irq_mode in 2 4; do
    if [ "$irq_mode" -eq 2 ]; then
        set -- NVreg_EnableMSI=0 NVreg_RegistryDwords=EnableMSI=1
    else
        set -- NVreg_EnableMSI=1 'NVreg_RegistryDwordsPerDevice=pci=0000:00:01.0;EnableMSI=0'
    fi
    if insmod /test.ko irq_allowed=$irq_mode "$@"; then
        echo NV_RS_VM_MODULE_LOADED_$irq_mode
        # RM API control and device nodes from userspace (tests/vm/rmapi_user_test.c).
        /rmapi_test || echo NV_RS_VM_RMAPI_FAIL exit $?
        if rmmod nv_rs_edu_test; then echo NV_RS_VM_CLEAN_UNLOAD_$irq_mode; else echo NV_RS_VM_UNLOAD_FAIL_$irq_mode; fi
    else
        echo NV_RS_VM_MODULE_FAIL_$irq_mode
    fi
done
sync
# Some busybox builds (Void Linux's, static and dynamic) have no poweroff applet: power off through the kernel
# instead, and keep init alive until it happens (an exiting init panics the guest, which fails the run).
poweroff -f 2>/dev/null || echo o > /proc/sysrq-trigger
while :; do sleep 1; done
INIT
chmod +x "$FS/init"
# Check each writer before publishing the archive. A POSIX pipeline only
# returns the last command's status, so gzip can hide a failed archive build.
stage=$(mktemp -d "$OUT/.initramfs.XXXXXXXX")
trap 'rm -f "$stage/files" "$stage/archive" "$stage/archive.gz"; rmdir "$stage"' 0
trap 'exit 1' HUP INT TERM
(
    cd "$FS"
    find . -print0 > "$stage/files"
    cpio --null -o -H newc < "$stage/files" > "$stage/archive"
)
gzip -n -1 < "$stage/archive" > "$stage/archive.gz"
mv "$stage/archive.gz" "$OUT/initramfs.cpio.gz"
