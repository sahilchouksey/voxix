# BUG1 — Hotkey first-set fails (alt → super+/ needs a second set)

Trace agent report. Working tree = `dev` @ `d6fa968`; `git diff HEAD` touches **no** file in
`core/src/shortcut/`, `core/crates/voxix-keys/src/`, or `ui/` (only `README.md`, `docs/assets/*`,
`tests/env/lib.sh`), so every line number below is against the committed code the `.deb` was built from.

---

## (1) Verbatim bug timeline

Source: `/tmp/opencode/voxix-firstrun.log` (the installed instance). Startup first, because it matters:

```
09:04:21 voxix-keys shortcuts initialized
09:04:21 Registered modifier-only hotkey 'alt' for 'transcribe' (no key: ...)      <- startup: listener L0 = alt, id "transcribe"
09:04:21 Shortcuts initialized successfully
...
09:37:31 start_voxix_keys_recording requested for binding 'transcribe'
09:37:31 shortcut capture: unregister 'transcribe' (alt)
09:37:31 shortcut capture: unregister 'transcribe_with_post_process' (ctrl+shift+space)
09:37:32 capture listener created for binding 'transcribe'
09:37:33 shortcut capture: re-register 'transcribe' (alt)                           <- resume re-reads the OLD value
09:37:33 Registered modifier-only hotkey 'alt' for 'transcribe'                      <- listener L1 = alt  (debug "Registered voxix-keys shortcut" is below file level, not shown)
09:37:33 hotkey sink for transcribe (SUPER+slash) adopted as external (pre-existing exact bind)
09:37:33 shortcut binding 'transcribe' changed to 'super+/'                          <- change #1 "COMPLETE" per log
            <<< user presses super+/ repeatedly: NOTHING fires (15 s) >>>
09:37:48 start_voxix_keys_recording requested for binding 'transcribe'
09:37:48 shortcut capture: unregister 'transcribe_with_post_process' (ctrl+shift+space)
09:37:48 shortcut capture: unregister 'transcribe' (super+/)                          <- unregisters the NEW raw (but there is nothing left to unregister)
09:37:49 capture listener created for binding 'transcribe'
09:37:49 shortcut capture: re-register 'transcribe' (super+/)                         <- resume_binding: THIS is what re-creates the listener
09:37:49 hotkey sink for transcribe (SUPER+slash) adopted as external (pre-existing exact bind)
09:37:49 shortcut binding 'transcribe' changed to 'super+/'                          <- change #2 = same value; steps 3+4 skipped (see §4)
            <<< super+/ works from here >>>
```

Log level is `Info` on the installed build (`core/src/lib.rs:63` default; 0 `[DEBUG]` lines in the file),
so the only per-registration line voxix-keys ever prints at Info is the **modifier-only** one
(`voxix_keys.rs:262-265`). The absence of any registration line for `super+/` at change #1 is therefore
expected and is *not* itself the anomaly — the anomaly is in the backend's maps (§3).

---

## (2) Full traced flow, file:line

### 2a. Frontend — the invoke order

`ui/voxix/HotKeyView.tsx`

| Step | Location | Call |
|---|---|---|
| user clicks the field | `HotKeyView.tsx:221-226` `start()` → `setCapturing(true)` | — |
| effect runs | `HotKeyView.tsx:151-214` | `listen("voxix-keys-event")` then **`commands.startVoxixKeysRecording(id)`** (`:208`) |
| chord arrives (`is_key_down && ev.key`) | `HotKeyView.tsx:197-198` | `commit([...mods, ev.key])` |
| `commit` | `HotKeyView.tsx:76-107` | **awaits `stopCapture()` first** (`:80`), then **`await updateBinding(id, "super+/")`** (`:98`) |
| `stopCapture` | `HotKeyView.tsx:59-74` | **`commands.stopVoxixKeysRecording()`** (`:68-69`) |

`ui/stores/settingsStore.ts:366-427` `updateBinding`: optimistic `set` (`:375-388`) → **`commands.changeBinding(id, binding)`** (`:390`) → `success`/`error` check (`:393-400`).

So the strict, sequential backend order is:

```
startVoxixKeysRecording ──► suspend_all_shortcuts
stopVoxixKeysRecording  ──► stop_recording, resume_all_shortcuts      <-- re-registers the OLD raw
changeBinding           ──► change_binding → change_binding_transaction
```

No double-fire: `commit` is guarded by `finishing.current` (`HotKeyView.tsx:78-79`) and the effect's
`cancelled` flag (`:150,155`). `updateBinding` runs exactly once per capture. The frontend is **not** the defect,
but it is the reason the *old* listener is alive when the transaction runs (§3, contributing factor B).

### 2b. Backend commands

* `core/src/shortcut/voxix_keys.rs:641-688` `start_voxix_keys_recording` → `super::suspend_all_shortcuts(&app)` (`:671`).
* `core/src/shortcut/voxix_keys.rs:693-705` `stop_voxix_keys_recording` → `state.stop_recording()` (`:702`) then **`super::resume_all_shortcuts(&app)`** (`:703`). The comment at `:699-701` ("A commit has already registered the new binding via change_binding; re-registering it here fails cleanly") describes an order that the frontend does **not** use — the frontend calls `stop` *before* `changeBinding`.
* `core/src/shortcut/mod.rs:834-859` `suspend_all_shortcuts`: per binding, `manager.suspend_binding(&id, &binding)` (`:847`) when a manager applies.
* `core/src/shortcut/mod.rs:866-901` `resume_all_shortcuts`: reads `get_settings(app)` (`:868`) — still `alt`, because `change_binding` has not run yet — and calls `manager.resume_binding(binding)` (`:882`).
* `core/src/shortcut/mod.rs:591-792` `change_binding` → with a manager: `validate_shortcut_for_implementation` (`:658-662`) → **`manager.change_binding_transaction(&binding_to_modify, &updated)`** (`:667`), where `binding_to_modify.id == updated.id == "transcribe"`.

### 2c. Suspend / resume on the manager (sink side)

* `linux_hotkey_sink.rs:3117-3131` `suspend_binding`: if `active.contains(id)` (`:3119`), `registrar.unregister(&app, binding)` (`:3123`), `active.remove(id)` (`:3126`). Sink ownership untouched.
* `linux_hotkey_sink.rs:3136-3166` `resume_binding`: `suspended=false` (`:3138`); if already `active` → `Ok` (`:3139-3141`); `ensure_locked` (`:3142` → for `alt`, `sink_spec` is `Ok(None)` → `EnsureReceipt::noop`, `:2182-2184`); **`registrar.register(&app, binding)`** (`:3147`) → `active.insert(id)` (`:3151`).

`registrar` in production is `BackendRegistrar` (`linux_hotkey_sink.rs:1860-1881`) → `super::register_shortcut_unchecked` / `unregister_shortcut_unchecked`.

### 2d. Dispatch into the voxix-keys backend (the id-keyed part)

`core/src/shortcut/mod.rs:497-527` `register_shortcut_unchecked`:
* `alt` is modifier-only → `:507-517` `state.register(binding)` on `VoxixKeysState`.
* `super+/` is not modifier-only → `:521-526` `effective_keyboard_implementation` → `KeyboardImplementation::VoxixKeys` → `voxix_keys::register_shortcut(app, binding)` (`:525`).

`core/src/shortcut/mod.rs:537-576` `unregister_shortcut_unchecked`:
* modifier-only → `rdev().unregister` (`:548-555`, a no-op here) then `voxix_keys::unregister_shortcut(app, binding)` (`:563-569`).
* printable → `voxix_keys::unregister_shortcut(app, binding)` (`:572-575`).

Both land in `VoxixKeysState::register/unregister` (`voxix_keys.rs:310-340`), which send a
`ManagerCommand::{Register, Unregister}` to the manager thread and **block on the response** (`:322`, `:338`).

### 2e. The manager thread maps — where the listener dies

`core/src/shortcut/voxix_keys.rs:130-239` `manager_thread` owns two maps (`:178-179`):

```rust
let mut binding_to_hotkey: HashMap<String, HotkeyId> = HashMap::new();
let mut hotkey_to_binding: HashMap<HotkeyId, (String, String)> = HashMap::new();
```

A key press fires only if the event's `HotkeyId` is found in `hotkey_to_binding` (`:183-191`).

* `do_register` (`:242-290`): self-heal `binding_to_hotkey.remove(binding_id)` (`:271-276`), then `manager.register(hotkey)` (`:278-280`), then **`binding_to_hotkey.insert(binding_id, id)`** (`:282`) and `hotkey_to_binding.insert(id, (binding_id, hotkey_string))` (`:283`).
* `do_unregister` (`:293-307`): **`if let Some(id) = binding_to_hotkey.remove(binding_id)`** (`:299`) → `manager.unregister(id)` (`:300-302`) → `hotkey_to_binding.remove(&id)` (`:303`). **Keyed by binding id only — the `current_binding` string is never consulted.**

`core/crates/voxix-keys/src/manager.rs:257-305` `HotkeyManager::{register, unregister}`: `register` inserts `HotkeyId(next_id++)` (`:270-272`), `unregister` removes by `HotkeyId` (`:290-292`). Pure in-memory `HashMap` edits under `state.lock()`; on Linux the listener is passive (`manager.rs:151-171`, `blocking_hotkeys: None`), so there is **no kernel/compositor round-trip** on register/unregister.

### 2f. The transaction

`linux_hotkey_sink.rs:3190-3357` `change_binding_transaction(old, new)`, with `old.id == new.id`:

| Line | Code | Effect for alt → super+/ |
|---|---|---|
| `:3202-3203` | `old_spec = sink_spec("alt")` → `Ok(None)`; `new_spec = sink_spec("super+/")` → `Ok(Some(SUPER+slash))` | — |
| `:3212-3216` | `same_effective_key = (None, Some) → false` | **full swap path** |
| `:3219-3227` | `ensure_key_locked(new_spec, "super+/", &new.id, false)` | sink side: `BindClassification::Exact` → adopted as External (`:2369-2399`, the `info!` at `:2391` — this is the "adopted as external" line). `record_binding=false`, so no id bookkeeping yet. |
| `:3232-3249` | **Step 3: `registrar.register(&self.app, new)`** | → `do_register("transcribe", "super+/")`: self-heal drops L1(alt), inserts **L2 = super+/** as `HotkeyId(2)`. `binding_to_hotkey = {transcribe → 2}`, `hotkey_to_binding = {2 → transcribe}`. |
| `:3254-3260` | `old_key = bindings_by_id.get("transcribe")` | `None` (alt had no sink) |
| `:3263-3264` | **Step 4: `registrar.unregister(&self.app, old)`** | → `unregister_shortcut_unchecked(old)` with `old.id == "transcribe"` → `do_unregister("transcribe")` → **removes `HotkeyId(2)` — the NEW listener**. Both maps now **empty**. Returns `Ok(())` (the id *was* present), so no rollback triggers. |
| `:3326-3353` | bookkeeping | `raw_by_id = {transcribe → "super+/"}`, `bindings_by_id = {transcribe → SUPER+slash}`, **`state.active.insert("transcribe")`** (`:3352`). |
| `:3356` | `Ok(ChangeOutcome::Complete)` | — |

Then `mod.rs:667-711` Complete arm: `needs_listener_swap("alt", "super+/")` → `old_no_sink && new_no_sink` = `true && false` = **false** (`:809-820`) → corrective swap **skipped** (correctly — the transaction was supposed to have done it). `settings.bindings.insert`, `write_settings` (`:703-704`), log `changed to 'super+/'` (`:669-673`).

**Net state after change #1:** settings = `super+/`; Hyprland has the consuming sink (external);
manager `active = {transcribe}`, `bindings_by_id = {transcribe → SUPER+slash}`; **voxix-keys `HotkeyManager.hotkeys` is empty**. Pressing super+/ is swallowed by the compositor sink (`exec, /bin/true`) and matched by nothing.

---

## (3) Root cause

### Primary

**`change_binding_transaction` registers the new listener and then unregisters the old one *by the same binding id*, against a backend whose unregister is id-keyed.** Step 4 (`linux_hotkey_sink.rs:3263-3264`) calls `registrar.unregister(old)`; `do_unregister` (`voxix_keys.rs:299`) ignores `old.current_binding` and removes whatever `HotkeyId` the id currently maps to — which step 3 just set to the new hotkey. The transaction's own doc-comment (`:3168-3189`, "register the new listener; unregister the old listener") and the test fake's comment (`:4789-4790`: *"Real backends drop the registration for THIS raw string; a same-id different-raw registration survives"*) both assume an **accelerator-keyed** backend. That is true for the Tauri plugin (`tauri_impl.rs:172` `global_shortcut().unregister(shortcut)` — see §8) but **false for both Linux backends voxix actually uses**:

* voxix-keys: `voxix_keys.rs:299` (`binding_to_hotkey.remove(binding_id)`)
* rdev (modifier-only fallback): `rdev_backend.rs:163` (`retain(|(id, _)| id != &binding.id)`)

This is a **regression introduced by `329350d`**, which added `change_binding_transaction` (`git log -S change_binding_transaction` → `329350d`). Before it, `change_binding` (parent `7b0ea7e`, lines 57-75 of the then-`mod.rs`) did **unregister old → register new**, which is the correct order for an id-keyed backend: the unregister removes the *old* mapping, the register then adds the new one.

The FakeRegistrar used by the unit tests (`linux_hotkey_sink.rs:4758-4796`) is `(id, raw)`-keyed — it models the backend the author *believed* existed. Hence `same_id_transaction_keeps_new_sink_bound` (`:5077-5126`) passes (verified: `cargo test --lib linux_hotkey_sink::tests` → **31 passed; 0 failed**) while production loses the listener.

Standalone reproduction (`/tmp/opencode/bug1-repro/src/main.rs`, mirrors `do_register`/`do_unregister`/transaction gating exactly):

```
#1 change #1 alt->super+/ : same_effective_key=false
#1   super+/ fires = false   (expected true)
#1   backend maps  : by_binding={} by_hotkey={}
#2 change #2 super+/->super+/ : same_effective_key=true  -> steps 3+4 SKIPPED
#2   super+/ fires = true   (expected true)
#2   backend maps  : by_binding={"transcribe": HotkeyId(3)} by_hotkey={HotkeyId(3): "super+/"}
```

### Contributing

* **A.** `resume_all_shortcuts` re-registers the OLD raw right before `change_binding` (`mod.rs:882`, via `stop_voxix_keys_recording` → `voxix_keys.rs:703`). This is why there is a live old listener for step 4 to (wrongly) target. It is also wasted work, but it is *not* the cause: even with no old listener, step 4's `do_unregister` would be a no-op and the new listener would survive — so the bug depends on the capture-suspend/resume dance preceding every UI change, which is exactly why it is "first set fails".
* **B.** `state.active.insert(&new.id)` at `:3352` records the binding as **active** in the manager even though the backend just lost it. This blinds the self-heal paths: `reconcile_locked` (`:3385-3539`) only targets sinks whose compositor bind is `!= Exact` (`:3442-3451`), and the sink *is* Exact; `check_health` is likewise mismatch-gated. `resume_binding` short-circuits on `active.contains` (`:3139-3141`). So nothing in the manager ever re-registers the lost listener.
* **C.** No log line distinguishes "listener registered" from "listener unregistered" at Info level for printable keys (`voxix_keys.rs:285-288`, `:304` are `debug!`), which is why the log says "COMPLETE" and looks healthy.

---

## (4) Why the second set worked

Change #2 is `super+/ → super+/` (same raw). Trace:

1. `start_voxix_keys_recording` → `suspend_binding("transcribe")` (`:3117`): `active` contains `transcribe` (inserted at `:3352` in change #1) → `registrar.unregister(binding{super+/})` → `do_unregister("transcribe")`: `binding_to_hotkey.remove` returns `None` (map already empty) → **no-op, `Ok(())`**; `active.remove`.
2. `stop_voxix_keys_recording` → `resume_all_shortcuts` → settings now say `super+/` → `resume_binding(binding{super+/})` (`:3136`): not active → `ensure_locked` (Exact, add reference) → **`registrar.register(super+/)`** (`:3147`) → `do_register` inserts **L3 = HotkeyId(3)**. **This is the step that actually restores the listener.** `active.insert`.
3. `change_binding("super+/", "super+/")` → transaction: `old_spec.key == new_spec.key` → **`same_effective_key = true`** (`:3213`) → steps 2, 3, 4 **all skipped** (`:3219`, `:3232`, `:3263`) → bookkeeping only → `Complete`. L3 survives.

So change #2 works **only because** `resume_binding` re-registered the listener and the same-key fast path then declined to touch it. The "fix" the user stumbled on is: *suspend + resume the binding after the transaction*. Any path that does that (a capture session, or — for a sink-backed binding — a Hyprland `configreloaded` with a mismatched sink) heals the state; nothing else does.

---

## (5) The "delay / resetting behavior" — quantified from code

There is **no debounce, poll, or timer between set and effective** in the success path. Everything is synchronous on the `change_binding` command thread:

* `registrar.register/unregister` block on a oneshot (`voxix_keys.rs:322`, `:338`); the manager thread's command loop has a `recv_timeout(10 ms)` idle slice (`:195`) so worst-case one-way latency is **≤ 10 ms**, typical ≪ 1 ms.
* `HotkeyManager::register` is a mutex + `HashMap::insert` (`manager.rs:258-281`); no ioctl, no `SYN`, no flush (the Linux listener is passive: `manager.rs:151-171`, `blocking_hotkeys: None`; the crate never issues `EVIOCGRAB` in the non-blocking constructor — `platform/linux/listener.rs` only grabs under `new_with_blocking`).
* Sink ensure: one `hyprctl binds -j` query (`:2347`) and, only when the bind is *missing*, `hyprctl keyword bind` + `verify_applied_locked` = up to **10 × 100 ms** (`:1491-1492`, `:2543-2546`). In this log the bind was pre-existing (`Exact` → adopted), so **0 polls**.

So when the transaction is correct the hotkey is live the instant `change_binding` returns. The *observed* "delay" is not a delay at all — it is the permanent dead state of §3 that happens to be cleared by the next capture session. The only periodic job that could in principle notice it is the sink monitor's **60 s** health check (`HEALTH_CHECK_INTERVAL`, `:1488`, `:4121-4124`), and it is gated on a *compositor-bind* mismatch (`:3442-3451`), so it would **never** heal this state — the user could have waited forever.

Frontend: no debounce either (`HotKeyView.tsx:98` awaits `updateBinding` directly).

---

## (6) Fix spec

### Invariant to restore

> **I1:** After `change_binding_transaction` returns `Complete`, the backend holds exactly one listener for `new.id` and it matches `new.current_binding`.
> **I2:** Every listener the transaction removes is one *it can name by accelerator*, never "whatever the id maps to now".
> **I3:** `state.active` contains an id only while the backend actually holds a listener for it.

### The deterministic fix (minimal): unregister old **before** register new

The backend contract is id-keyed; the transaction must respect it. Reorder steps 3 and 4 so the old listener is removed while the id still maps to it, then the new one is added. This is exactly the pre-`329350d` order and exactly what the id-keyed contract requires; there is no window in which the hotkey fires wrongly because (a) the compositor sink for the *new* key is already ensured in step 2 (so the new key is already consumed by the compositor during the gap) and (b) the old key, during the sub-10 ms gap, is simply not matched — which is the user's intent (they just replaced it).

**File: `core/src/shortcut/linux_hotkey_sink.rs`, `change_binding_transaction`, lines 3230–3322.** Replace the "3. register new … 4. unregister old" block with "3. unregister old … 4. register new", keeping the rollback semantics. Concretely:

```rust
// --- REPLACE lines 3230-3322 with: -------------------------------------------
        // 3. Unregister the OLD listener FIRST. The Linux backends are
        //    binding-id keyed (`voxix_keys::do_unregister`,
        //    `rdev_backend::unregister`): an unregister after the new
        //    register would remove the NEW listener under the same id.
        if !same_effective_key {
            if let Err(e) = self.registrar.unregister(&self.app, old) {
                error!(
                    "hotkey sink: old listener unregister failed during change of '{}': {e}; rolling back",
                    new.id
                );
                // Nothing new exists yet; only release the new sink reference
                // that step 2 may have created (by id AND by key: ensure ran
                // with `record_binding` skipped but `desired` references it).
                if let Some(new_spec) = &new_spec {
                    self.release_locked(&mut state, &new.id);
                    self.drop_sink_reference(&mut state, &new_spec.key, &new.id);
                } else {
                    self.release_locked(&mut state, &new.id);
                }
                // Re-verify + re-register the old listener: a failed unregister
                // may have torn it down on the backend side.
                let restore_err = match &old_spec {
                    Some(old_spec) => self
                        .ensure_key_locked(&mut state, old_spec, old_raw, &old.id, false)
                        .and_then(|_| {
                            self.registrar
                                .register(&self.app, old)
                                .map_err(|msg| self.backend_error(&state, &old.id, old_raw, msg))
                        }),
                    None => self
                        .registrar
                        .register(&self.app, old)
                        .map_err(|msg| self.backend_error(&state, &old.id, old_raw, msg)),
                };
                match restore_err {
                    Ok(()) => {
                        match &old_spec {
                            Some(old_spec) => {
                                state
                                    .bindings_by_id
                                    .insert(old.id.clone(), old_spec.key.clone());
                            }
                            None => {
                                state.bindings_by_id.remove(&old.id);
                            }
                        }
                        state.raw_by_id.insert(old.id.clone(), old_raw.to_string());
                        state.active.insert(old.id.clone());
                        recompute_initialized(&mut state);
                    }
                    Err(e3) => {
                        error!("hotkey sink: restoring the old binding failed: {e3:?}");
                    }
                }
                return Err(SinkError::Safety(HotkeySafetyError::new(
                    HotkeySafetyCode::ApplyFailed,
                    &new.id,
                    new_raw,
                    format!("Changing the shortcut failed while stopping the old listener ({e}); the previous shortcut was restored."),
                    true,
                )));
            }
        }

        // 4. Register the new listener (the id is now free on the backend).
        if !same_effective_key {
            if let Err(e) = self
                .registrar
                .register(&self.app, new)
                .map_err(|msg| self.backend_error(&state, &new.id, new_raw, msg))
            {
                // Steps 2–4 failure: release only the new ownership and put the
                // old listener back so the user's shortcut keeps working.
                if let Some(new_spec) = &new_spec {
                    self.release_locked(&mut state, &new.id);
                    self.drop_sink_reference(&mut state, &new_spec.key, &new.id);
                } else {
                    self.release_locked(&mut state, &new.id);
                }
                let _ = match &old_spec {
                    Some(old_spec) => self
                        .ensure_key_locked(&mut state, old_spec, old_raw, &old.id, false)
                        .and_then(|_| self.registrar.register(&self.app, old)),
                    None => self.registrar.register(&self.app, old),
                };
                match &old_spec {
                    Some(old_spec) => {
                        state.bindings_by_id.insert(old.id.clone(), old_spec.key.clone());
                    }
                    None => {
                        state.bindings_by_id.remove(&old.id);
                    }
                }
                state.raw_by_id.insert(old.id.clone(), old_raw.to_string());
                state.active.insert(old.id.clone());
                recompute_initialized(&mut state);
                return Err(e);
            }
        }
// --- lines 3252-3260 (old_key capture) stay BEFORE this block; lines 3324-3356 are unchanged ---
```

Note on `old_key` (`:3254-3260`): it reads `bindings_by_id.get(&old.id)` and must still execute **before** the mapping swap at `:3327-3337`. In the reordered code it is unaffected by the listener order because `registrar.unregister` never touches `bindings_by_id`.

**Why not fix the backend instead (make `do_unregister` accelerator-aware)?** It would work, but it is the larger, riskier diff: `do_unregister`'s id-only contract is relied on by `unregister_shortcut_unchecked`'s own comment (`mod.rs:557-562`: "a binding change must clear the previous binding in every backend that holds it"), by `rdev_backend.rs:159-160` ("Remove by binding id: computing the modifier from the current string would abort on a combo binding"), and by the rollback path that unregisters `new` by id at `:3272`. Changing the contract means auditing every caller; reordering the transaction touches one function and has a single, testable invariant.

**Secondary (hygiene, same PR, optional but recommended):**

* `mod.rs:699-701` (`stop_voxix_keys_recording` comment) is wrong — update it to say the frontend stops *before* `change_binding`, and that `resume_all_shortcuts` therefore re-registers the old raw which the transaction then replaces. Consider skipping `resume_all_shortcuts` for the binding id being recorded (`stop_recording` knows it via `recording_binding_id`, `voxix_keys.rs:447-449`) — saves one register/unregister pair per change. Not required for correctness once I1–I3 hold.
* Promote the listener lifecycle to `info!` in `voxix_keys.rs` (`:285-288` → `info!("voxix-keys: registered '{}' for '{}'", …)`, `:304` → `info!("voxix-keys: unregistered '{}' for '{}'", …)`). Cheap, and it would have made this bug a one-line log read.

### Regression tests (pure; the harness already exists — `Harness::hyprland_no_monitor()`, `linux_hotkey_sink.rs:4895`)

The existing fake must first be made honest, otherwise every new test is meaningless:

**T0 — fix the fake. `linux_hotkey_sink.rs:4777-4795` `FakeRegistrar::unregister`.** Change it to drop **by id only** (matching `voxix_keys.rs:299` / `rdev_backend.rs:163`):

```rust
            inner
                .unregistered
                .push((binding.id.clone(), binding.current_binding.clone()));
            // Real Linux backends are binding-id keyed: unregistering removes
            // whatever accelerator the id currently maps to (voxix_keys.rs
            // do_unregister, rdev_backend.rs unregister).
            inner.registered.retain(|(rid, _)| rid != &binding.id);
            Ok(())
```

Update the stale comment at `:4718-4720` and `:4789-4790` accordingly.

**T1 — `same_id_transaction_keeps_new_sink_bound` (`:5077`)** — with T0 alone this test **fails on the current code** (regression guard for the reported bug: `h.registrar.has("transcribe")` at `:5125` becomes false because step 4 removes the just-registered entry). Add one assertion so the failure names the defect:

```rust
        assert_eq!(
            h.registrar.registered(),
            vec![("transcribe".to_string(), "super+.".to_string())],
            "THE DEFECT: exactly one listener, for the NEW raw, must survive the transaction"
        );
```

**T2 — new: `first_set_from_modifier_only_to_printable_keeps_listener`** — the exact user scenario. Register `alt` via `register_checked`, `suspend_binding`, `resume_binding` (re-registers `alt`), then `change_binding_transaction(alt → "super+/")`; assert `registrar.registered() == [("transcribe","super+/")]`, `!registrar.has_raw("alt")`, `state.active.contains("transcribe")`, `bindings_by_id["transcribe"] == SUPER+slash`. (Add a `has_raw(&self, raw)` helper next to `has`, `:4736-4743`.)

**T3 — new: `sink_backed_to_modifier_only_keeps_listener`** — the reverse direction (`super+/ → alt`), same assertions mirrored. Exercises the `new_spec == None` arm of the reorder.

**T4 — new: `printable_to_printable_same_id_keeps_new_listener`** — `super+/ → super+.` (both sinks), assert exactly `[("transcribe","super+.")]` and that the old owned sink was released (reuses the body of T1 with an `Owned` old sink).

**T5 — `transaction_rollback_restores_old_sink_on_old_unregister_failure` (`:5133`)** — re-check under the new order: `fail_unregister(true)` now fails at the *first* backend call; assert the old listener is still the only one registered and the outcome is `Err`. Extend with a second test `transaction_rollback_on_new_register_failure_restores_old_listener`: `fail_register(true)` *after* the old unregister succeeded (toggle between the two calls via a shared flag the fake reads), assert `registrar.registered() == [("transcribe", <old_raw>)]`.

**T6 — pure order test, no harness:** `voxix_keys.rs` has no unit tests for `do_register`/`do_unregister`. They are static fns over `&mut HashMap`s but take a `&HotkeyManager` (needs evdev). Extract the map bookkeeping into a pure helper `fn maps_register(maps: &mut HotkeyMaps, id, raw, hotkey_id)` / `maps_unregister(maps, id)` and unit-test: (a) register A, register B same id → one entry (B); (b) register B then unregister id → empty; (c) **the documented invariant**: "unregister(id) after register(id,new) removes `new`" — this is the sentence the transaction's author got wrong, and a test that states it in code prevents the next reader from repeating it.

All of T0–T5 run on `tauri::test::MockRuntime` with `FakeControl` (no hyprctl, no monitor thread: `start_monitor=false`), i.e. pure unit tests; the current suite already runs in **1.80 s**.

### Live check (the user runs this, after rebuilding the `.deb`)

```
# fresh settings (transcribe = alt), start Voxix, then in Settings:
1. Record Transcribe → press Super+/  → release.
2. Immediately (no re-set) press Super+/ in any app.
   EXPECT: recording starts on the FIRST press.
3. tail -n 40 ~/.local/share/dev.xix3r.voxix/logs/voxix.log | grep -E "shortcut|hotkey"
   EXPECT (with the info! promotion): "unregistered 'transcribe' for 'alt'" then
          "registered 'transcribe' for 'super+/'", in THAT order, and no second
          unregister after the register.
4. Repeat with Transcribe → Alt (reverse direction) and with Ctrl+Shift+Space → Super+,
   (post-process binding) — first press must work each time.
```

Negative check (what the old build does, for contrast): step 2 does nothing; step 3 shows only the
sink "adopted as external" line and `changed to 'super+/'`.

---

## Same-class issues found (sweep of every consumer of the swap/resume/transaction machinery)

| # | Site | Exposure | Verdict |
|---|---|---|---|
| S1 | **`transcribe_with_post_process`** via `change_binding` (`mod.rs:591`), any id ≠ `cancel` | **EXPOSED — identical.** Same Complete arm, same transaction; the id-keyed unregister kills the new listener whenever `same_effective_key == false`. Only the default (`ctrl+shift+space`, non-printable → `sink_spec = None`) makes it *look* fine today: from `ctrl+shift+space → super+,` the first set fails exactly like the report. | **Covered by the fix** (it is backend-order, id-agnostic). T2–T4 use the `transcribe` id; parametrize one over both ids for the guard. |
| S2 | **`cancel` binding** (`mod.rs:632-644`) | **Not exposed.** Early-returns before the transaction: settings write + `reconcile_fallback` only; the cancel shortcut is registered dynamically by the recording lifecycle (`register_cancel_shortcut`, `:156-167`) and on Linux it is a no-op (`voxix_keys.rs:578-584`, `tauri_impl.rs:185-191`). No listener swap happens. | None needed. |
| S3 | **Capture cancelled with Escape** (`HotKeyView.tsx:173-176` → `stopCapture`) | **Not exposed.** `stop_voxix_keys_recording` → `resume_all_shortcuts` re-registers from settings (which still hold the old raw) → old listener restored, `active` set. No transaction runs. Correct. | None needed. |
| S4 | **Implementation switching mid-session** | **Does not exist as a runtime path.** The only write to `keyboard_implementation` is the startup fallback `mod.rs:122-124`, which runs *before* any registration on the chosen backend (`:126`), so no old listener exists on the new backend. No command changes it later (grep: no `change_keyboard_implementation`). | None needed. (If a runtime switch is ever added, it must unregister-all on the old backend *before* register-all on the new — the pre-`329350d` order again.) |
| S5 | **Startup** `init_shortcuts` (`mod.rs:95-153`) → `voxix_keys::init_shortcuts` (`voxix_keys.rs:534-575`) → `register_shortcut_checked` | **Not exposed — and the reason is instructive.** Startup only ever **registers** (`register_shortcut_checked`, never unregister), one id at a time, each into an empty id slot. `do_register`'s self-heal (`voxix_keys.rs:271-276`) is a no-op on first use. The change path is different in exactly one way: **it performs an unregister *after* a register on the same id**. The bug class is therefore precisely "register-then-unregister on an id-keyed backend", and startup has no such sequence. (Side note, not a bug: modifier-only bindings are registered twice at startup — once by `voxix_keys::init_shortcuts:566` and again by the loop at `mod.rs:143-149` — visible as the duplicate `Registered modifier-only hotkey 'alt'` lines at 09:04:21; the self-heal makes it idempotent.) |
| S6 | **`resume_binding`** (`linux_hotkey_sink.rs:3136-3166`) | Not exposed. It is guarded by `active.contains` and does ensure → register only. It is in fact the *accidental healer* of this bug. | None. |
| S7 | **`reconcile_locked` step 4** (`:3476-3502`) | Not exposed to the register/unregister-order bug (it unregisters in step 1 via `unregister_active`, then re-registers in step 4 — the correct order). But it inherits **contributing factor B**: it only runs for ids whose *sink* mismatches, so it cannot heal a lost listener with an intact sink. | Not fixed here; the transaction fix removes the only producer of that state. A listener-level health probe (compare `state.active` against `HotkeyManager::hotkey_count()`) would be the defensive follow-up — out of scope for a minimal fix. |
| S8 | **Rollback inside the transaction** (`:3271-3280`): `registrar.unregister(&self.app, new)` | **Exposed on the current code in the opposite direction**: because unregister is id-keyed, this "unregister new" is correct *only by accident* (the id maps to new at that point). Under the reordered fix it becomes "unregister old (already done) → no-op", which is why the reordered rollback above re-registers `old` unconditionally. | Covered by T5. |
| S9 | **`change_post_process_enabled_setting`** (`mod.rs:1386-1406`): `register_shortcut_checked` / `unregister_shortcut_checked` on the post-process binding | Not exposed. Single-direction calls, never a register-then-unregister pair. | None. |
| S10 | **Secure Input fallback** (`secure_input.rs:450-517` `reconcile_fallback`, `:416` / `:466`) | **Not exposed, and not on Linux.** The whole `imp` is `#[cfg(target_os = "macos")]` (`:94-95`); the Linux `imp` (`:539-540`) stubs every fn to a no-op. Even on macOS it drives `tauri_impl` directly, which is accelerator-keyed and `is_registered`-guarded (`tauri_impl.rs:117-121`), and it unregisters all previous shadows (`:465-472`) *before* registering the next set (`:484-495`) — the correct order. | None. |
| S11 | **rdev modifier-only path** (`mod.rs:507-519`, `rdev_backend.rs:143-166`) | Exposed in principle (id-keyed at `:163`), but unreachable as a *bug* today: rdev only ever receives modifier-only bindings, and for a modifier-only → modifier-only change `needs_listener_swap` is `true`, so `mod.rs:684-701` performs **unregister → register** (the correct order). It would become exposed only if rdev were routed through the transaction. | None; note the ordering contract in a comment at `mod.rs:684`. |
| S12 | **Manager-absent path** (`mod.rs:739-772`, X11/non-Hyprland) | Not exposed: **unregister old → register new** (`:740` then `:763`). This is the pre-`329350d` order, kept. It is further evidence for which order is correct. | None. |

Summary: the class is **one defect** — the transaction's step-3/step-4 order — with **two exposed sites**
(S1 both user-facing bindings; S8 the rollback). Everything else either never performs the
register-then-unregister-on-same-id sequence (S2, S3–S6, S9–S12) or already uses the correct order (S12, S10).

---

## (7) Hex reference notes

Hex does not have a "transaction" at all because it does not re-register an OS listener on a
binding change. Each shortcut is a persistent state machine (`DictationHotkey`) that owns its
binding as a plain field; the single Linux evdev reader pushes every `InputEvent` into every
machine (`src/recognition.rs:921` → `hotkeys.process(input_event, capture_at)` → `src/recognition/hotkeys.rs:518-523`
`machine.process(event, at)`), and the machine matches against `self.binding`.

* **In-place rebind:** `src/suppression/hotkey.rs:482-487`
  ```rust
  pub fn set_binding(&mut self, binding: RuntimeHotkey) {
      if matches!(self.state, State::Idle { .. }) && self.binding != binding {
          self.binding = binding;
          self.state = State::IDLE;
      }
  }
  ```
  A binding change is a field write. There is no unregister, therefore no window, no id-vs-accelerator
  question, and no "first set" state to get wrong.
* **Applied from settings, every time settings are read:** `src/recognition/hotkeys.rs:263-267` (`configure` → `rebind(&mut self.raw, …)`), `:276` (`self.dictation.set_binding(hotkeys.dictation)`), and `src/recognition/hotkeys.rs:553-572` `rebind(slot, binding, now)`: `Some(machine) => machine.set_binding(binding)`, `None => *slot = Some(DictationHotkey::new(...))`. Idempotent; a same-value change is a no-op by construction.
* **Guarded only by machine state:** a rebind is refused while the machine is mid-recording (`State::Idle` check above) and while a capture is active (`src/recognition/hotkeys.rs:268-274` reports the recording as ended if its shortcut was unbound). That is the one thing hex has to be careful about; voxix's suspend-during-capture already gives the equivalent guarantee.
* **Portal path (GNOME/KDE) does rebind at the desktop level** and hex's note there is relevant: `src/linux/input.rs:514-521` `portal_shortcut_id` — "A desktop keeps the trigger it stored for an id and ignores a later `preferred_trigger` (GNOME, KDE), so a shortcut changed in Hex gets a new id". I.e. where hex *cannot* mutate in place, it still avoids the "replace under the same id" trap by using a fresh id for the new accelerator — the same class of care this bug lacked.

**Verdict: adapt, with the minimal fix now and hex's shape as the direction.**

* Voxix's `HotkeyManager` is already hex-shaped underneath — `register()`/`unregister()` are in-memory `HashMap` edits on a persistent passive listener (`manager.rs:257-305`); nothing OS-level is cycled. The *only* reason a binding change goes through unregister/register is the `HotkeyId`-per-accelerator design of `HotkeyManager`. The **minimal, deterministic** fix is therefore the reorder in §6 (restore I1–I3 in the one function that violates them). It is strictly smaller than touching the backend contract and is fully unit-testable with the existing harness.
* The **hex-faithful** follow-up (recommended as a separate, non-blocking PR): give `VoxixKeysState` a `rebind(binding_id, new_raw)` command that, inside the manager thread, does `binding_to_hotkey.remove(id)` → `manager.unregister(old_id)` → `manager.register(new)` **atomically as one command** (`hotkey_to_binding` updated in the same step), and have the transaction call *that* instead of two independent `registrar` round-trips. That removes the two-step dance from the sink manager entirely and makes "exactly one listener per id" a backend invariant rather than a caller obligation — which is precisely what hex's `set_binding` achieves by construction. It is not needed to fix the reported bug and should not block the release.

---

## (8) Sources

Primary (code read for this trace):

* voxix working tree @ `d6fa968`: `core/src/shortcut/mod.rs`, `linux_hotkey_sink.rs`, `voxix_keys.rs`, `tauri_impl.rs`, `rdev_backend.rs`, `core/crates/voxix-keys/src/manager.rs`, `platform/linux/listener.rs`, `core/src/secure_input.rs`, `core/src/commands/mod.rs`, `core/src/lib.rs`, `ui/voxix/HotKeyView.tsx`, `ui/stores/settingsStore.ts`.
* `git log -S change_binding_transaction` → `329350d`; parent `7b0ea7e:core/src/shortcut/mod.rs` `change_binding` (unregister→register order).
* Test run: `cargo test --lib linux_hotkey_sink::tests` (in `core/`) → `31 passed; 0 failed; 321 filtered out; finished in 1.80s`.
* Reproduction: `/tmp/opencode/bug1-repro/src/main.rs` (standalone; output quoted in §3).
* hex clone `/tmp/opencode/hex-src`: `src/suppression/hotkey.rs:482-487`, `src/recognition/hotkeys.rs:263-276, 518-523, 553-572`, `src/recognition.rs:921`, `src/linux/input.rs:514-521`.

Web (the `websearch` tool returned HTTP 402 — provider out of credits — so every claim below is from `gh api` / `webfetch` against primary sources; two independent primary sources agree on the load-bearing fact):

1. **Tauri plugin `GlobalShortcut::unregister` is accelerator-keyed** — https://raw.githubusercontent.com/tauri-apps/plugins-workspace/v2/plugins/global-shortcut/src/lib.rs : `unregister(shortcut)` → `run_main_thread!(… m.0.unregister(shortcut))` then `self.shortcuts.lock().unwrap().remove(&shortcut.id())` where `id = shortcut.id()` (the accelerator's hash). This is why `tauri_impl.rs:172` is immune to the transaction order, and why the test fake's "real backends drop the registration for THIS raw string" comment is true *only* for the Tauri plugin.
2. **Re-registering an already-registered shortcut fails** — https://github.com/tauri-apps/global-hotkey/blob/dev/src/platform_impl/x11/mod.rs (via `gh api repos/tauri-apps/global-hotkey/contents/src/platform_impl/x11/mod.rs`): `register` returns `Err(Error::AlreadyRegistered(hotkey))` both when X11 `grab_key` answers AlreadyGrabbed (lines ~158-166; it ungrabs the ignored-modifier grabs first) and on the in-map check (`Some(_) => Err(Error::AlreadyRegistered(hotkey))`, line 184). `unregister` is keyed by the `HotKey` value (lines 55-66). Cross-check: the plugin-level `tauri_impl.rs:117-121` guards with `is_registered(shortcut)` and returns "already in use" — voxix already defends against this on the Tauri path. **No known re-registration race** was found: the `tauri-apps/tauri-plugin-global-shortcut` repo has issues disabled (`gh issue list` → "has disabled issues"); searching `tauri-apps/tauri` for register/duplicate/re-register surfaced #10025 ("Global shortcut event fire twice on macOS"), which the maintainer closed as pressed+released, not a duplicate registration (https://github.com/tauri-apps/tauri/issues/10025). Not applicable to this bug in any case: the affected backends are voxix-keys and rdev, not the plugin.
3. **evdev: no grab/flush is involved in a hotkey add/remove on voxix's Linux path** — https://raw.githubusercontent.com/torvalds/linux/master/Documentation/input/event-codes.rst : evdev is a passive, stateful event stream (`EV_KEY` value 1/0/2, `EV_SYN/SYN_REPORT` framing, `SYN_DROPPED` only on buffer overrun). voxix-keys never issues `EVIOCGRAB` in the constructor it uses (`manager.rs:151-171` `HotkeyManager::new()` → `blocking_hotkeys: None`; grabs exist only under `new_with_blocking`, used on macOS/Windows per `voxix_keys.rs:152-169`). So "does a new grab take effect immediately / is a SYN flush needed" is moot here: a hotkey add is a `HashMap::insert` under a mutex (`manager.rs:272`) and takes effect on the very next event the reader loop processes. This is what makes §5's "no delay" claim hold.
4. **Hyprland `bind`/`unbind` semantics — NOT settled by a primary source in this session.** The wiki URLs (`wiki.hyprland.org/Configuring/Binds/`, `wiki.hypr.land/Configuring/Binds/`) and the source path `src/managers/KeybindManager.cpp` on `hyprwm/Hyprland` all returned 404 (repo/wiki reorganised), and the recursive tree listing was truncated by GitHub. What voxix relies on is documented in-tree: "`unbind` is key-wide — it removes **every** same-key bind, so it is only ever issued for an unreferenced, process-owned key after a fresh query proves the exact sink and no conflict" (`linux_hotkey_sink.rs:1220-1222`, implemented in `drop_sink_reference` `:2653-2675` with a fresh `list_binds` immediately before the unbind). This is not load-bearing for BUG1: the log shows the sink side did its job at both changes ("adopted as external (pre-existing exact bind)"), and the fix in §6 does not change any sink call ordering.
