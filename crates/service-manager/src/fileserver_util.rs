//! Shared `aP` [`alan_ap::FileServer`] helpers re-exported from [`alan_sysfs::util`].

pub(crate) use alan_sysfs::util::{
    buffer_write, encode_pretty_json, join_lines, node_identity, parse_single_line_ctl, slice_bytes,
};
