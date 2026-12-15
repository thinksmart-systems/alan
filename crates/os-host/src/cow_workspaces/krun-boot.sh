set -e
/bin/busybox --install -s /bin
# The pinned guest kernel creates a dummy interface even without a NIC.
if test -d /sys/class/net/dummy0; then ip link delete dummy0; fi
mount -o bind /deps /deps
mount -o remount,bind,ro /deps
exec /mount --offline
