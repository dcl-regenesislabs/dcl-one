# Bevy Explorer

## Native Linux CI dependencies

When changing APT setup, mirror fallback, or package acquisition for native Explorer CI:

- Check the effective settings on the pinned Ubuntu runner images (Jammy and Noble where used).
  Use `apt-config dump` after setup and verify source files and mirror lists.
  Check `apt.conf.d` load order for settings that a later fragment can override.
- Base failure parsing on real output or the matching APT version's implementation for the exact
  command and mode. Index updates, `install --download-only`, and ordinary installs emit
  different summaries. Test final fetch errors through mirror indirection with both the canonical
  source and concrete mirror host names.
- Stream diagnostics as they arrive and keep bounded classification state. Test a retryable transfer
  failure and a mixed case where a fatal diagnostic vetoes fallback. On timeout, use any final
  stderr captured. Per-attempt progress lines describe attempts, so classify final package failures
  from final diagnostics.
- Apply one wall-clock deadline per APT transfer to both the index update and package download, on
  the first attempt and the retry. Verify that timeout and interruption stop the process group and
  reap APT, even if a helper still holds stderr open. Keep dpkg outside the transfer deadline and
  preserve APT's repository signature and package integrity checks.
- From the repository root, run `python3 -m unittest discover -s tooling/tests -p 'test_bevy_linux_deps.py' -v`.
  For retry or timeout changes, capture an isolated Ubuntu run or failure injection showing the
  fallback decision, live diagnostics, and acquisition cleanup where applicable.
