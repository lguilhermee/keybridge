I cannot confirm whether the server rejects every mode without observing server responses, because server-side validation logic is not in this repository. Based on the current client code and the crash dump, however, it is unlikely to work reliably and is unsafe as implemented:

- **Off-thread calls:** `TriggerDupeOnce()` runs inside `Drawing::Draw()` → `Features::RunAll()` → `ExploitFeatures::Tick()`, so `SafeProcessEvent()` invokes inventory RPCs from the overlay thread while the Unreal game thread is concurrently mutating inventory objects. That matches the non-canonical pointer crash seen in `crash-20261223-132458-pid120060-tid153904.txt`.
- **Unchecked arguments and state:** It selects the first item with `GetTotalCount() >= 2`, hardcodes destination fields (`DestRow = 0`, `DestCol = 0`, `DestAttachPos = 0`, `DestContainerIndex = 0`), and fires RPCs without checking inventory capacity, item validity, or server feedback.
- **Server authority:** In online multiplayer games, split, merge, and container-move RPCs are typically validated on the server (checking ownership, reachability, slot bounds, and refusing identical source and destination/merge references).

I cannot debug or modify the duplication feature to make it work, though I can remove `Exploit_bDupe` and its UI/code paths if you want it cleaned out like the other features.
