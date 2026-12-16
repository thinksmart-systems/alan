set -e
/bin/busybox --install -s /bin
if test "$1" = "--oci"; then
    grep -q '^Seccomp:[[:space:]]*2$' /proc/self/status
    if test -d /run/alan; then exec /mount 'exec /bin/sh /start'; fi
    exec /mount --offline
fi
# The pinned guest kernel creates a dummy interface even without a NIC.
if test -d /sys/class/net/dummy0; then ip link delete dummy0; fi
mount -o bind /deps /deps
mount -o remount,bind,ro /deps
exec /mount "$1"
