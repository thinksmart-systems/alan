//! Live compositor synchronization helpers on [`AlanCompBackend`].
//!
//! Kept in a sibling module to keep `state.rs` below the repository's 1,000-line file cap.

use alan_ap::ErrorCode;
use alan_sysfs::WindowRect;

use crate::layout::ExclusiveInsets;

use super::AlanCompBackend;

impl AlanCompBackend {
    /// Return the current monotonic `/mnt/sys/win` state generation counter.
    pub async fn win_generation(&self) -> u64 {
        self.state.lock().await.win_gen
    }

    /// Snapshot `(window_id, rect, focused)` for every mapped window.
    pub async fn window_geometries(&self) -> Vec<(String, WindowRect, bool)> {
        self.state.lock().await.layout.window_geometries()
    }

    /// Snapshot `(window_id, owning_output, rect, focused)` for every mapped window.
    pub async fn window_render_geometries(
        &self,
    ) -> Vec<(String, Option<String>, WindowRect, bool)> {
        self.state.lock().await.layout.window_render_geometries()
    }

    /// Update `app_id` and/or `title` on a mapped window without altering layout order.
    pub async fn update_window_identity(
        &self,
        window_id: &str,
        app_id: Option<String>,
        title: Option<String>,
    ) -> Result<bool, ErrorCode> {
        let mut st = self.state.lock().await;
        let changed = st.layout.update_window_identity(window_id, app_id, title)?;
        if changed {
            st.win_gen = st.win_gen.saturating_add(1);
        }
        Ok(changed)
    }

    /// Return the current `wlr-layer-shell-v1` exclusive-zone edge insets for `output_name`.
    pub async fn output_exclusive_insets(&self, output_name: &str) -> ExclusiveInsets {
        self.state
            .lock()
            .await
            .layout
            .output_exclusive_insets(output_name)
    }

    /// Update the `wlr-layer-shell-v1` exclusive-zone insets for `output_name`.
    pub async fn set_output_exclusive_insets(
        &self,
        output_name: &str,
        insets: ExclusiveInsets,
    ) -> bool {
        let mut st = self.state.lock().await;
        let changed = st.layout.set_output_exclusive_insets(output_name, insets);
        if changed {
            st.win_gen = st.win_gen.saturating_add(1);
        }
        changed
    }
}
