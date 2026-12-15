# Runs in a dedicated rootless user and network namespace. libkrun takes
# ownership of this process and exits with the guest workload's status.
import ctypes as c
import os
import sys

lib = c.CDLL("libkrun.so.1")


def checked(result):
    if result < 0:
        raise OSError(-result, os.strerror(-result))
    return result


checked(lib.krun_set_log_level(1))
ctx = checked(lib.krun_create_ctx())
checked(lib.krun_set_vm_config(ctx, 1, 256))
# No implicit socket impersonation, including through the VMM's Unix sockets.
checked(lib.krun_disable_implicit_vsock(ctx))
checked(lib.krun_set_root(ctx, os.fsencode(sys.argv[1])))
args = (c.c_char_p * 3)(b"sh", b"/boot.sh", None)
env = (c.c_char_p * 2)(b"PATH=/bin", None)
checked(lib.krun_set_exec(ctx, b"/bin/busybox", args, env))
checked(lib.krun_start_enter(ctx))
sys.exit(125)
