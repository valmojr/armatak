# UAS observation development smoke test

The opt-in observation endpoint publishes simulated telemetry over a connected UDP socket. The observing client sends discovery queries from that same configured peer endpoint. The Arma operator selects the source locally. Discovery currently exposes the selected camera name, and camera information reports zero capture and streaming capabilities.

## Reproduce the first milestone

Use an Altis test mission with CBA, ACE, ArmaTAK and two UAVs named `uasAlpha` and `uasBravo`. Run the SQF examples locally on the operator's client. On the same machine, bind the observer to UDP 14550 and configure its request destination as UDP 14551.

```sqf
["127.0.0.1:14551", "127.0.0.1:14550"] call armatak_uav_fnc_startObservation;

[uasAlpha, "00112233-4455-4677-8899-aabbccddeeff", 7, "FPV", [39.9, 25.1, 100], 0]
    call armatak_uav_fnc_selectObservationSource;
```

Use mission-authored home coordinates as latitude, longitude and MSL metres. The last argument is the calibrated ASL-to-MSL offset for the simulation. Replace the illustrative coordinates and offset with the mission's values when checking map placement. Source position currently uses the Altis map transform. The selected camera argument identifies the source for MAVLink camera discovery.

Switch camera on the same aircraft with the same UUID and system ID. Give a second aircraft its own UUID and system ID.

```sqf
[uasAlpha, "00112233-4455-4677-8899-aabbccddeeff", 7, "Turret", [39.9, 25.1, 100], 0]
    call armatak_uav_fnc_selectObservationSource;
[uasBravo, "10112233-4455-4677-8899-aabbccddeeff", 8, "FPV", [39.9, 25.1, 100], 0]
    call armatak_uav_fnc_selectObservationSource;
call armatak_uav_fnc_stopObservation;
```

Observe platform and camera heartbeats, position, attitude and home. Request message 259 from component 100 and verify the selected camera model field. Send an arming request and verify that the simulator state stays unchanged. Stop the session and verify that the endpoint stops sending. Repeat with mission end and operator respawn. System IDs are reserved only inside the running local endpoint. Mission authors supply coordinated IDs when multiple endpoints share a link.

## Evidence

| Capability | Environment | Evidence |
|---|---|---|
| SQF input, identity conflicts, MAVLink framing and camera queries | Rust fixture and UDP loopback | Passed |
| SQF integration | HEMTT 1.23.1 | Static check passed |
| Native extension entry points | Windows x64 DLL from the HEMTT dev package | Start, sample, six UDP frames and stop passed through RVExtensionArgs in loopback |
| Independent decoder and ATAK/UAS Tool | Fixed client versions | Pending interoperability test |
| Dedicated authority, CoT, isolated camera capture, video and KLV over UDP/SRT | Vanguarda reference revision and Arma 3 | Remaining roadmap work |

Baselines are ArmaTAK `93c8489ab024c5f293ea0240e10ad0adb081405e` and Vanguarda `0635e675d72a2fb5d6d537a98e08d65ef72d72e1`.

## Follow-up environment check (2026-11-30)

The Windows working tree is at the ArmaTAK baseline above. The Vanguarda WSL checkout could not be inspected: WSL returned access denied, so its current HEAD and working tree remain unverified. No Arma process was visible in this execution environment and the mission could not be inspected. No isolated camera-capture technique was run; the existing FFmpeg desktop capture is not evidence of a selected UAV camera.

The legacy EUD path resolves an externally supplied video URI and includes it in the MAVLink system payload. The optional observation profile does not currently advertise a stream and has no ACE entry. It is not yet a camera publisher.

| Scenario | Result and evidence |
|---|---|
| Observation fixture | 62 of 65 Rust tests passed in this environment; loopback and two other tests failed with timeout or access denied. |
| Synthetic RTSP relay | Previously reported 14-second H.264 bars and ffprobe/HLS success; no new run here. |
| Arma camera, switching and MediaMTX | Blocked: no accessible live mission; no video capture or client decoding verified. |
| ATAK/UAS Tool and Vanguarda | Not tested in this session; client versions unavailable. |
| Packaged DLL | Root and `.hemttout/dev` DLLs had identical SHA-256 `7ac5a50aad36d4e670975a20f3c25d84aeaf9e3b4c9bf85dea7d7cd2b6fb9d6c`; they predate the current `video_stream.rs` change. |

`hemtt check` failed before checking because its launcher could not resolve GitHub. Workspace formatting and strict Clippy still fail on existing findings; `cargo-llvm-cov` is unavailable. The requested `armatak-validate` workflow is not present in this checkout or exposed in the current environment. No KLV, UDP MPEG-TS or SRT synchronization is claimed.

### Live R2T enumeration

On Arma 3 2.22.0.154089, the packaged Windows extension command `uas:list_render_textures` returned `avterminalpip0 2048x2048 frame=4294967295 | avterminalpip1 2048x2048 frame=4294967295`, with extension status `[0,0]`, after opening the AR-2 UAV terminal. The terminal had shown driver and gunner previews. This confirms enumeration only: the `4294967295` frame value is not evidence of a fresh frame, the texture contents have not been read, and behavior with the terminal closed is unknown. A staging-texture readback under the engine's graphics lock, followed by independent image inspection and freshness checks, is still needed before using either texture as a video source.

### Readback experiment (not yet validated in game)

The Windows diagnostic command `uas:capture_render_texture` acquires the engine graphics lock, copies a supported BGRA8/RGBA8 texture to a D3D11 staging texture and writes one BMP in the game's Windows temporary directory. It is a single-frame diagnostic, not a video publisher. Unsupported formats, multisampling and missing textures produce explicit status strings. It does not establish that a texture remains live while the terminal is closed.

To test against the already-open UAV terminal, execute this locally in the debug console, close the console and open the UAV terminal within 15 seconds. Keep both previews visible until the result appears. The command records both results in the Arma RPT as well as a hint:

```sqf
[] spawn {
    sleep 15;
    private _a = "armatak" callExtension ["uas:capture_render_texture", ["avterminalpip0"]];
    private _b = "armatak" callExtension ["uas:capture_render_texture", ["avterminalpip1"]];
    diag_log format ["ArmaTAK R2T capture: %1 / %2", _a, _b];
    hint str [_a, _b];
};
```

Open the two BMPs at the `SAVED` paths and compare them to distinguishable pilot and gunner views. Repeat with the terminal closed and with view direction changed; verify pixel differences rather than relying only on file existence. The operation takes the game graphics lock and is experimental: a crash or stall must be reported as a failed test, not treated as a successful capture. No live readback or RTP/RTSP publication has been demonstrated as of this note.

Live test on 2026-11-30: the two calls returned `UNSUPPORTED_DXGI_FORMAT_27` with extension status `[0,0]`; no BMP was produced. DXGI 27 is `R8G8B8A8_TYPELESS`. The subsequent implementation accepts this 4-byte RGBA layout and equivalent sRGB/typeless variants, but this correction still requires an in-game test.

Retest on 2026-11-30 21:41:38: both calls returned `SAVED` with status `[0,0]`, writing 2048x2048 BMPs. Independent inspection found zero non-black RGB pixels in both files. Therefore file creation and successful return do not prove camera capture. Whether the surfaces were actively rendering, or another detail of the D3D readback is wrong, is unresolved. Do not advertise or stream these frames as camera video.

Controlled matching-name test at 23:31:53: capture of `armatakprobe` returned `SAVED`, `frame=133464`, `nonblack=0/4194304`. Unlike the earlier experiment, the capture found the requested name and the engine returned a frame identifier different from `4294967295`. The extracted pixels were still all black. Frame identifier semantics and whether the returned underlying resource is the one displayed remain unverified; a non-sentinel value alone does not establish freshness or a valid GPU copy.

Repeat at 23:35:54: the operator reported the picture was visible, but the capture returned `frame=4294967295` and `nonblack=0/4194304`. The current implementation ignores the shader-resource and render-target views returned by the callback, and maps subresource 0. Whether those views refer to different resources or a different subresource must be inspected; this is a hypothesis, not an established cause. A controlled D3D readback test remains necessary.

### R2T readback v2 (engine 2.22.154258, PROFILING)

The earlier black frames and `frame=4294967295` were an engine bug: `RVExtensionGGetR2TTexture` only enumerated idle textures, so an active R2T was never returned and the same-name entries that did appear had never been written. Bohemia fixed the enumeration in 2.22.154258 (PROFILING branch). `uas:list_render_textures` and `uas:capture_render_texture` were replaced by:

- `uas:r2t_list`: under one `RVExtensionGLock`, enumerates every texture and returns `OK count=N | name WxH frame=F fmt=D(NAME) samples=S mips=M ptr=P | ...` (`frame=never` is the `0xFFFFFFFF` sentinel).
- `uas:r2t_read [name, path]`: under one lock, for each match (up to four), runs `GetDesc`, resolves MSAA if needed, copies to a `D3D11_USAGE_STAGING` texture and runs `Map(D3D11_MAP_READ, 0)`, a blocking map that honours `RowPitch`. It writes the most recently rendered match as a 32-bit BMP and returns `OK name= w= h= frame= fmt= samples= mean= max= nonblack= gpu_ms= lock_ms= total_ms= matches= candidates=[frame:mean,...] file=`. `mean` is the Rec.601 mean luma (0 to 255). The BMP is always written inside `%TEMP%\armatak-r2t-v2`: an empty `path` writes `<name>.bmp`, and any other `path` must be relative, made of plain names (no `..`, root or drive), and end in `.bmp` (else `ERR_PATH_OUTSIDE_TEMP` or `ERR_PATH_MUST_END_IN_BMP`). R8G8B8A8 and B8G8R8A8/X8 (TYPELESS, UNORM and SRGB) are supported. Any other format returns `ERR_UNSUPPORTED_FORMAT fmt=N`.

Both commands run only when called. Results are also logged to `armatak.log`.

In-game validation on 2.22.0.154258: `uas:r2t_read` read a scripted R2T at mean 122 (camera aimed at the ground) and 207 (aimed at the sky), and `avterminalpip0` / `avterminalpip1` with the UAV terminal open at mean 145 and 133. All four images were inspected and show the expected views. Costs measured:

| Case | `gpu_ms` | `lock_ms` | Game fps |
|---|---|---|---|
| Scripted R2T only | 2.2 | 2.9 to 3.4 | not recorded |
| UAV terminal open | 7 to 9 | 30 to 36 | about 6 to 18 |

A blocking read on the game thread is therefore unsuitable for video.

### R2T continuous publishing

`uas:r2t_start [name, fps, url]`, `uas:r2t_tick`, `uas:r2t_status` and `uas:r2t_stop` publish one R2T as H.264 over RTSP/TCP. `uas:r2t_diag [name, fps, mode]` starts a session without an encoder for diagnosis, with `mode` set to `lock` (take and release the graphics lock), `enum` (lock and enumerate) or `copy` (lock, enumerate, copy and map, then discard the frame). Nothing runs until a session is started. `fps` is 1 to 30. `url` must be `rtsp://` or `rtsps://`, printable ASCII, with a host. The name follows the same rule as `r2t_read`.

#### Crash with capture on an extension thread

The first in-game run of the earlier design crashed Arma 3 2.22.154258 about one second after `uas:r2t_start`, with `Internal error: Rendering command buffer to small` followed by `Application terminated intentionally` (exception `0xDEAD`). At the time the PiP was visible, the game was running at 92 fps and the UAV terminal was closed. `armatak.log` shows ffmpeg starting 0.7 s after the start command, so at least one frame had been captured and passed to the encoder.

In that design a thread owned by the extension called `RVExtensionGLock`, `RVExtensionGGetR2TTexture` and the D3D immediate context 15 times per second. The main hypothesis is that these calls ran concurrently with the engine recording its rendering commands. That remains a hypothesis:

- No debugger was available to read the crash dump.
- The dump contains the names of the extension's capture, encoder and ffmpeg-log threads. That shows they existed, not where they were or which thread raised the error.
- The five earlier single reads on the game thread did not crash, but they are too few to show that 15 reads per second on the game thread are safe.

#### Capture only on the game thread

Capture now happens only inside `uas:r2t_tick`, which script calls on the game thread from a per-frame handler, for example `addMissionEventHandler ["EachFrame", { "armatak" callExtension ["uas:r2t_tick", []] }]`. The extension rate-limits ticks to the session fps; extra calls return `OK skip` without touching the engine.

- All engine and D3D access goes through a single gateway: `GLock`, enumeration, `CopySubresourceRegion`, the `DO_NOT_WAIT` map, and creating and releasing staging textures. It is used only from the thread that started the session.
- A tick from any other thread is refused with `ERR_WRONG_THREAD` before any engine call and increments `foreign`.
- `uas:r2t_stop`, which also runs on the game thread, releases the staging textures under the lock. If it runs on another thread, they are deliberately leaked rather than released without the lock. It first marks every session stopped and kills its ffmpeg, then waits at most 100 ms in total for the encoder threads; an encoder still blocked in a connect or probe ends by itself and never starts ffmpeg again.
- No extension thread calls the engine.

The cost moves onto the game thread and is reported as `tick_ms_avg` and `tick_ms_max`. This includes waiting for the lock and copying the mapped rows out of the staging texture. With the UAV terminal open, earlier blocking reads measured a `lock_ms` of 30 to 36 ms. Ticks in that situation are expected to be expensive; this has not been measured with the new design yet.

**Capture step.** Each tick does the following under one `GLock`:

1. Enumerate the name and keep the most recently rendered match.
2. Try `Map(D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT)` on staging copies made on earlier ticks, oldest first. `DXGI_ERROR_WAS_STILL_DRAWING` increments `gpu_busy` and skips the map without waiting.
3. If `lastSeenFrameID` is new, `CopySubresourceRegion` the surface into the free one of two staging textures, after a `ResolveSubresource` for MSAA surfaces. The same id, or `0xFFFFFFFF`, counts as `repeat` and is neither copied nor sent.

Staging and resolve textures are created only when size, format or sample count change. Such a change increments `size_changes`. A missing texture increments `missing` and sets the state to `waiting_texture`. An unsupported format sets `state=error` with the reason in `last_error`. None of these end the session.

**Ticks stopping.** If no tick arrives for 3 s (the handler was removed, the mission ended, or the single-player game is paused):
- **Publish mode:** the status shows `state=paused_no_ticks`, and the encoder keeps re-sending the last frame (counted in `keepalive`) for up to 5 minutes, so viewers stay connected through a pause. After that the state is `stalled_no_ticks` and ffmpeg is stopped (`ffmpeg=stopped_no_ticks`).
- **Other modes:** `stalled_no_ticks` at once.
- **What still stops at once:** `uas:r2t_stop` (the mod calls it on disconnect, death and mission end, and when the mission display closes) and process exit, through the kill-on-close job.
- **Leaving the mission:** the mod stops the stream on `Ended`, `MPEnded` and when display 46 unloads (not on restart), and again in the preInit of the next mission. Only a stream that escaped all of those holds its last frame for the 5 minutes.
- Video starts again when frames return.

**Encoding.** Conversion happens on the encoder thread, outside the lock: RGBA or BGRA to BGRA, box-downscaled by an integer factor to fit 1280 px, with even edges, so a 2048x2048 R2T becomes 1024x1024. A one-frame mailbox links the tick and the encoder. A frame that replaces an unsent one counts as `dropped`, so a slow encoder never queues frames or blocks the game.

The frames go to an external `ffmpeg` (from `PATH`, or `ARMATAK_FFMPEG`) as raw BGRA on stdin, with wall-clock timestamps. Encoding uses `libx264 -preset ultrafast -tune zerolatency`, yuv420p, no B-frames and a GOP of two seconds, and publishes over `-f rtsp -rtsp_transport tcp`. Nothing is linked into the DLL.

**The ffmpeg process.**

- It is started without a console window, with every argument passed separately and no shell.
- A size change restarts it.
- It runs in a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so it dies with the game process. It is also killed on `uas:r2t_stop`, when ticks stall, and on `DLL_PROCESS_DETACH`.
- Logs show the URL with any `user:password@` replaced by `***@`, and ffmpeg's stderr lines are redacted the same way.

**Reaching the server.** Before starting ffmpeg, the encoder thread (never the game thread) opens and closes a TCP connection to the URL's host and port, with a 1 s timeout. If that fails, the state becomes `unreachable`, the error names `host:port` (never credentials), and ffmpeg is not started.

Once ffmpeg runs, a dedicated writer thread is the only code that blocks on its stdin, so a stuck write never holds up the encoder or `uas:r2t_stop`. The encoder kills ffmpeg and retries when any of the following happens:

- One write makes no progress for 3 s.
- ffmpeg muxes no frame for 6 s while frames are being offered (from `-progress`, see below).
- The pipe breaks.
- ffmpeg exits.

Retries wait 1 s at first and double up to 30 s. The wait resets once frames are delivered again.

**Frozen texture.** When ticks keep arriving but no new frame does (the R2T stopped renewing), the encoder re-sends the last frame every 400 ms, about 2.5 fps. This stops the server from dropping the session on its read timeout. These re-sends are counted in `keepalive`.

**Status.** `uas:r2t_status` returns:

- `state`, `mode`, `fps_target` and `fps_real`. `fps_real` is the rate of frames ffmpeg actually muxed to the RTSP connection over the last 5 s, read from `-progress pipe:1` (its `frame=` count), including keepalive re-sends. In publish mode `state=running` requires a delivered frame within the last 2 s. Otherwise it shows `connecting`, `unreachable` or `backoff`.
- `src`, `out` and `last_frame`.
- Tick counters: `calls`, `skipped`, `ticks`, `last_tick_ms_ago`, `tick_ms_avg`/`tick_ms_max`, `read` and `foreign`.
- Frame counters: `new`, `repeat`, `dropped`, `keepalive`, `gpu_busy`, `missing`, `sent` (written to ffmpeg), `delivered` (muxed by ffmpeg) and `size_changes`.
- Lock timing: `lock_ms_avg`/`lock_ms_max` (wait plus hold) and `hold_ms_avg`.
- `ffmpeg`, `link` (`idle`, `unreachable`, `connecting`, `delivering` or `backoff`), `ffmpeg_starts`, the redacted `url`, `ffmpeg_last` and `last_error` (the most recent error, kept after recovery).

After a stop it keeps returning the final values.

#### In-game results on 2.22.0.154258

- **Diagnostic ladder.** Lock, enum, copy and publish all ran without a crash. `tick_ms_avg` was 0.4 to 1.2 ms. Running 15 captures per second on the game thread for more than 2 minutes without a crash supports the hypothesis that the earlier crash came from capturing on a separate thread. It does not prove it.
- **No video, yet the status said `running`.** The ladder ran with the RTSP server no longer up. The status showed `running` throughout, with `sent=3`, `dropped=744`, `ffmpeg=running` and `last_error=none`, and `fps_real` read 96.87 from those 3 frames.
  - With port 8554 closed, ffmpeg stays alive for over 25 s without exiting or printing an error, and the pipe write blocks after 3 frames.
  - The server probe, the write and mux watchdogs and the delivery-based `fps_real` and `state` described above address this.
- **With the server up.** Video went out at a steady 15 fps for almost 4 minutes (`sent=3898`).
  - In the first 60 s ffmpeg dropped twice. The R2T stopped renewing frames and the server closed the session on its read timeout.
  - The keepalive re-send described above addresses this.
- **When the R2T keeps renewing.** It keeps updating with the displaying control at 2x2 pixels and with a 0.99 fade. It freezes with the control off-screen, with `ctrlShow false`, and with no control at all. A scripted R2T therefore needs a visible, if tiny, control showing it.

**Verification without the game.**

- Two tests on a D3D11 WARP device drive the capture state machine: readback of new frames, skipped repeats, the MSAA resolve, size changes and unsupported formats.
- A test uses a WARP test engine that records the calling thread of every lock, enumeration and release. It runs `lock`, `enum` and `copy` sessions and checks the following:
  - The rate limit holds.
  - A tick from another thread is refused before any engine call.
  - Nothing touches the engine while ticks are absent, and the status shows `stalled_no_ticks`.
  - A missing texture is reported.
  - Stop releases the staging textures under the lock on the ticking thread.
- An ignored end-to-end test (`ARMATAK_E2E_RTSP_URL=rtsp://127.0.0.1:8554/e2e cargo test --release -- --ignored synthetic`) ticks a 2048x2048 WARP surface at about 200 Hz, rate-limited to 15 fps. The frames go through the mailbox, the encoder thread and ffmpeg to MediaMTX 1.22.1 and are read back with ffmpeg:
  - Gray levels 100 and 200 read back at mean luma 100.00 and 200.00, at 15.0 fps.
  - Of 2514 tick calls, 2272 were skipped by the rate limit.
  - All 728 engine calls came from the ticking thread.
  - After 2 s without ticks the state was `stalled_no_ticks` and ffmpeg had been stopped.
- Another ignored test confirms that ffmpeg runs inside the extension's kill-on-close job.
- Network tests, each on its own free port, never 8554:
  - **Closed port:** `unreachable`, with ffmpeg never started.
  - **TCP listener that accepts and never answers:** ffmpeg is restarted 5 times in 9 s, with `delivered=0`, `fps_real=0.00` and `state` never `running`; stop takes 39 ms.
  - **Ignored test, MediaMTX started later on its own port:** delivery is picked up 1.1 s after the server comes up. A frame reads back at mean 100.0, with `fps_real` at 14.8. A 6 s freeze against a 3 s server read timeout is held by 13 keepalive re-sends without an ffmpeg restart. Killing the server is reported within 1.6 s.

**Watched in ATAK over WiFi.** The scripted-camera R2T ran for 5 minutes into ATAK on a phone: 4216 frames delivered at 14.7 fps on average, one ffmpeg start, 54 keepalive re-sends and no drop while the texture was frozen. The game ran at 38 to 65 fps, with `tick_ms_avg` 1.1 ms and `tick_ms_max` 24 ms. That run used `r2t(name,1.0)` on a 512x512 texture and published 512x512: the picture looked about 4:3 on the phone while the in-game control looked 16:9 (see the aspect notes below).

### Publishing the UAV camera from the mod

The mod publishes the turret camera of the UAV the player is connected to. There is no separate switch: it rides on the existing client UDP socket and MAVLink broadcast.

**Settings.** The URL is the one the UAV already announces: the UAV's 3DEN video URL first, then the Video Feed URL of the client dialog (`fnc_resolveVideoUri`).
- The camera is published only when that URL is `rtsp://` or `rtsps://` and its host is this machine: `127.x`, `localhost`, `[::1]`, `0.0.0.0` or this machine's LAN address. Any other URL (an external camera, `rtp://`) is announced unchanged and nothing is published.
- **Announced URL.** Whatever ATAK receives (MAVLink `VIDEO_STREAM_INFORMATION`, the mDNS advertisement) has a loopback host replaced by the LAN address. That address comes from `uas:lan_ip [eudAddress]`: the IPv4 of the interface that routes to the EUD, else of the default route; it never resolves names and never returns loopback. If it is unknown, the placeholder `rtsp://undefined:554/fpv` is announced instead of a loopback URL, and a warning is logged once.
- The publisher itself still uses the URL as configured, e.g. `rtsp://127.0.0.1:8554/uas1`, so a server on the same PC is reached over loopback.
- Fixed in passing: in the old `fnc_resolveVideoUri`, the `exitWith` inside `if (!isNull _uav) then {...}` only left the `then` block, so the 3DEN URL was never returned. The 3DEN URL now does take priority, as the code intended.
- Not covered: the server-side video CoT (`fn_send_uas_video_cot`, sent by the CoT router) still sends the raw 3DEN URL. A 3DEN URL with `127.0.0.1` would reach ATAK there unchanged; use the LAN address in 3DEN URLs.

**Lifecycle.** `fnc_updateCameraStream` runs from the MAVLink broadcast handler every 0.5 s.
- It starts the stream when the EUD is connected, the player and the connected UAV are alive and the URL qualifies, and it stops it otherwise. A UAV switch stops the old stream and starts the new one. A failed start is retried every 10 s, with one notification per distinct error.
- `fnc_startCameraStream` does the following:
  - It stops any previous session, including one started by a pasted script.
  - It calls `uas:r2t_publish ["armatakuas", 15, url, 1024, 576]`.
  - It creates a `camera` with `cameraEffect ["Internal", "Back", "armatakuas"]`.
  - It adds one `EachFrame` handler, the `Ended` and `MPEnded` mission handlers and the player's `Killed` and `Respawn` handlers. It also adds an `Unload` handler on display 46, which closes when the mission is left from the menu, the editor preview is closed or the client is disconnected. Restarting the mission does not close it (tested 2026-12-30: the safety net below stopped the stream). Pause, map and minimizing do not close it. On `Unload` the stream stops at once and `UAV camera stream stopped (Mission closed)` is logged, with no notification.
- `fnc_cameraStreamFrame` is the `EachFrame` handler and the only caller of `uas:r2t_tick`. Each frame it does the following:
  - It stops the stream if the UAV is gone or dead, if the player is dead or if the connected UAV changed.
  - It keeps a 2x2 pixel `RscPicture` showing the texture in the bottom-left corner of displays 46 (mission), 12 (map), 160 (UAV terminal) and 49 (pause menu) when they exist, and recreates a control whose display went away and came back.
  - It moves the camera, then ticks.
- `fnc_stopCameraStream` is idempotent. It removes the six handlers, deletes the controls, terminates and destroys the camera and calls `uas:r2t_stop`. `fnc_stopMavlinkBroadcast` calls it, so the existing disconnect paths (EUD disconnected, socket errors) also stop the stream.
- Each mission start calls `uas:r2t_stop` in the uav preInit as a safety net, before the new mission loads (this is what stops the stream on restart, and when the menu background loads after leaving to the menu). It logs `UAV camera stream left from the previous mission stopped` only when a stream was still running. A stream that escaped both `Unload` and `Ended` would otherwise hold its last frame for 5 minutes (see Ticks stopping).
- The EUD link stops the same way. The client postInit adds an `Unload` handler on display 46 for the whole mission, and the client preInit runs the safety net. Both call `uas:leave_mission`, which stops the UDP clients (position, LRF, CoT), the mDNS advertisement, the MAVLink endpoint and the observation session. It sends no callback and does not wait for the endpoint listener, which ends within its 500 ms read timeout. It replies `OK not_running` when nothing ran, and then nothing is logged. Otherwise the log shows `EUD link stopped (Mission closed): OK released udp,mdns,endpoint` on `Unload`, or `EUD link left from the previous mission stopped: ...` at the next mission start. The TAK TCP link is not stopped. Death, respawn, pause, map, a UAV switch and minimizing keep the EUD link. After leaving, connecting the EUD again starts everything fresh, and `uas:start_observation` no longer replies `ALREADY_STARTED`.
- Nothing depends on the UAV terminal or on `avterminalpip`.

**Pose and zoom: the feed is the engine's view of one source.** The rule is that the feed shows what the player would see in that UAV's driver or turret view: the same position, direction, up vector and zoom. Nothing is offset or reframed, for any UAV model.
- **Sources.**
  - Each stream has an explicit source, `"turret"` or `"driver"` (`armatak_uav_camSource`).
  - `fnc_cameraSources` reads both from the UAV's config, as the engine defines its views. `fnc_cameraPose [uav, source]` resolves the pose of one source for the current frame.
  - The default at start is the seat the player holds in the terminal, else the turret when the UAV has one. Superseded: both sources are now published, one path each (see "Driver and turret cameras").
- **Placement.** The camera is attached to the UAV at the source's memory point (`attachTo [uav, [0,0,0], point, false]`), and its direction and up are set relative to the UAV each frame. It moves with the vehicle as rendered.
  - **Why:** the earlier `setPosASL` each frame placed it where the UAV was when the script ran, one frame behind the rendered airframe.
  - **What is not followed:** with `false`, the camera follows the point's position but not the rotation of its bone, so the direction is set explicitly.
- **Turret:**
  - **Position:** the turret's `memoryPointGunnerOptics`, the point the engine puts the gunner optics camera at; else `uavCameraGunnerPos`.
  - **Direction:** the turret weapon's `weaponDirection` (turret `[0]`, else the first turret with gunner optics), which is the engine's record of where the turret points; else the `uavCameraGunnerPos` → `uavCameraGunnerDir` memory pair.
  - **Up vector:** from the UAV's up vector, as for a yaw and pitch turret mounted on the airframe.
  - **Default zoom:** `initFov` of the first `OpticsIn` class.
- **Driver:**
  - **Position:** `memoryPointDriverOptics`, else `uavCameraDriverPos`.
  - **Direction:** the body's forward axis, turned by `initAngleX`/`initAngleY` of the view class (`ViewOptics` with a driver optics model, else `ViewPilot`), fixed to the body. Both are 0 on the Darter and the Greyhawk.
  - The `uavCameraDriverPos` → `uavCameraDriverDir` pair is not used: it belongs to the terminal's small picture, and in game it was 15.0 to 15.1° away from the engine's driver view.
  - The Darter has no `pilotCamera` class, so `getPilotCameraDirection` does not apply.
  - **Default zoom:** `initFov` of `ViewOptics` when the UAV has a `driverOpticsModel`, else of `ViewPilot`.
- **Examples from the game's config:**
  - AR-2 Darter: turret optics `PIP0_pos`, Wide `initFov` 0.5, Medium 0.1, Narrow 0.0286; driver optics `pip_pilot_pos`, `ViewOptics` `initFov` 0.75.
  - MQ4A Greyhawk: turret optics `commanderview`; driver optics `PiP0_pos`.
- **When the player is in that view** (`cameraOn` is the UAV, the player holds that seat in `UAVControl`, and `cameraView` is `GUNNER` or `INTERNAL`): the player's own camera is copied exactly. Position, direction, up and zoom all come from it.
  - The zoom is measured from the screen projection of a point 0.57° off axis, which gives tan(hfov/2), as `CBA_fnc_getFov` does. `camSetFov` is given tan(hfov/2) × safeZoneH / safeZoneW.
  - In game that formula read 0.5 in the Darter's turret view, the `initFov` of its Wide optic, so it is in the same unit as the config.
  - The status log says whether a frame was exact (`exact_view=true`).
- **What cannot be read outside the view.**
  - **Zoom:** there is no command for the zoom of a view the player is not in. The feed uses the last zoom measured in that view, else the config `initFov`. A zoom change made in the terminal's small picture, or by another player, is not seen.
  - **Free look:** the driver's free look is not followed either.
- **Airframe:** in its internal views the engine does not draw the vehicle's exterior, while a scripted camera draws it. No generic way is known to hide one object from one scripted camera only. `hideObject` would also hide the UAV from the player's own view. The feed therefore shows whatever exterior parts are visible from the engine-defined position and direction; nothing is moved to avoid them.
- **Diagnostic:** for the turret, about every second the resolver measures two angles, in degrees: between the memory point pair and `weaponDirection`, and between the `lockedCameraTo` target and `weaponDirection`. The 30 s status log line carries `source`, `exact_view`, `fov` and `turret_check=[memory, lock]`, with -1 for not available.
- **More checks while the player is in the view**, also in the status log:
  - `pos_check=[distance, speed, ratio]`: the distance from the engine view to our point, the UAV speed, and that distance over the distance flown in one frame. A ratio near 1 confirms a one-frame lag in the measurement.
  - `driver_check`: the angle between the engine driver view and our config driver direction. It should be near 0.

**Vision modes.** The R2T camera has its own effect, set with `"armatakuas" setPiPEffect [0|1|2]` (normal, night vision, thermal). The handler applies `currentVisionMode` of the source's crew member (`gunner` for the turret, `driver` for the driver) when it changes. This was trivial to add but is not verified: whether that command reports the mode the player selected in the turret is the open question. The thermal palette is the default one.

**Aspect.**
- **What `r2t(name, aspect)` does.** Its second argument is the aspect of the projection, not of the texture; the texture size comes from `#(argb,w,h,1)`.
- **The stretched test run.** It rendered a 1:1 projection into a 512x512 texture and published it square. The in-game control was 0.4 x 0.3 GUI units, which is wider than square on screen. So at least one side showed the square frame at a non-square shape: the control in game, or the phone player, which may fit the frame to its view. Which one was not confirmed in game.
- **What the mod renders.** It renders `#(argb,1024,1024,1)r2t(armatakuas,1.7778)`: a 16:9 projection into a square power-of-two texture. A round object therefore sits in the texture as an ellipse 1.78 times taller than wide. `uas:r2t_publish` area-resamples it to a 16:9 frame with square pixels, which makes it round again. No sample aspect ratio metadata is needed.
- **Confirmed in game.** The engine honours the aspect argument. In the raw texture saved with `uas:r2t_read`, a sphere is taller than wide, and it is round in the 16:9 frame and in ATAK.
- **Texture size and the PiP quality setting.**
  - The engine does not always deliver the size asked for. Every status line of the in-game runs shows `src=512x512` for the requested 1024x1024, and the engine's own UAV terminal texture `avterminalpip0` was also 512x512.
  - The owner's `Arma3.cfg` has `pipQuality=2`. The wiki's example output of `getVideoOptions` gives `pipQuality` as a size in pixels: 2048 for `pipQualityName` "VeryHigh". So the PiP quality video option sets the render-to-texture size, and at the owner's setting that size is 512.
  - **Confirmed in game:** PiP Low gave 512x512, and Ultra gave 2048x2048, although the texture string asks for 1024x1024. The texture size is the player's PiP setting, not ours.
- **Earlier claim corrected.** The note above claimed that the width was kept 1:1 at 1024x576. That held only for a 1024 texture. With the 512 texture delivered in game, the frame published as 1024x576 was upscaled 2x.
- **One constant output size.** `uas:r2t_publish [name, fps, url, 1024, 576]` always publishes exactly 1024x576, resampled from any texture size, up or down.
  - The previous rule (never upscale, publish 512x288 from a 512 texture) changed the output size when the PiP setting changed mid-session. In game at 21:13:02 the output went from 512x288 to 1024x576 and ffmpeg restarted. ATAK retried once in the same second, was told "no stream is available" and never came back.
  - A source size change no longer touches ffmpeg.
- **Being honest about detail.** The status field `detail` reads `full` or `limited_by_source_upscaled_x2.00` (output pixels per source pixel), from the last frame actually converted. `fnc_checkCameraTexture` tells the player once per mission, and again only if the case changes:
  - **Texture smaller than 1024x576:** "Your PiP quality video setting (Low) renders the UAV camera at 512x512 pixels. ATAK still receives 1024x576, but upscaled, with less detail. For a sharper picture raise Options, Video, PiP quality."
  - **Texture larger than 1024:** a note that it costs frame rate for detail the stream drops, and that a PiP quality giving 1024x1024 is enough.
  - **PiP disabled** (`isPiPEnabled` false): nothing is rendered, the stream is not started, and the player is told once.
- **Other sizes.** The resampler handles any source size, square or not. `uas:r2t_start` keeps its old behaviour: an integer downscale to fit 1280.

**Cost**, measured on this PC with Arma running:
- **Encoder thread, per frame, release build** (`convert_cost`):
  - 512²→512²: 2.1 to 3.4 ms.
  - 1024²→1024x576: 6.7 to 9.0 ms, about 12% of one core at 15 fps.
  - 2048²→1024x576: 14 to 18 ms.

  This work is off the game thread.
- **Game thread, per captured frame** (`warp_capture_cost`, on the CPU WARP device): 0.27 ms at 512² and 1.1 to 1.2 ms at 1024² (max 2.1 ms). That is about 0.9 ms more per captured frame for the 1024² texture, taken by the mapped copy of 4 MB instead of 1 MB. In game the texture was 512², so this 1024² cost has not been paid there yet. The GPU render at 1024² was not measured.

**Tests.**
- `publish_size_is_exact_and_validated`: exactly 1024x576 from seven source sizes (256² to 2048², 2048x1024, 1280x720, 1024x512), flat colours exact, weights summing to one, size limits (even, 16 to 1920).
- `circle_stays_round_at_16_9`: an ellipse drawn as a 16:9 projection draws a circle, in 1024², 2048², 512² and 2048x1024 textures. It comes out as a 300 px circle within 2 px at 1024x576, upscaled or not. The old path keeps it 1.78 times taller.
- `circle_stays_round_through_rtsp` (ignored, `ARMATAK_TEST_MEDIAMTX`): the same frame goes through x264, a MediaMTX on a free port and ffmpeg decoding. It decodes at 1024x576 with the circle 300.0 x 300.4 px (ratio 0.999).
- `source_size_change_keeps_the_same_reader` (ignored, `ARMATAK_TEST_MEDIAMTX`):
  - **Setup:** one ffmpeg RTSP reader reads 12 s from our own MediaMTX (3 s read timeout, free port) while the source changes from 512² to 2048² to 1024².
  - **Result:** the reader received 164 frames over 13.5 s and ended cleanly. `out` stayed 1024x576 with one ffmpeg start, and `detail` read `limited_by_source_upscaled_x2.00` for 512² and `full` for 2048².
- `paused_ticks_keep_the_same_reader` (ignored, same setup):
  - **Setup:** ticks stop for 7 s, more than twice the server's read timeout, with the real 1 s stall threshold of the test.
  - **Result:** the state was `paused_no_ticks` at 4 s and 7 s with ffmpeg running, and `keepalive` went from 0 to 16. One reader received 198 frames over 15.1 s without reconnecting, the state returned to `running` with one ffmpeg start, and stop took 42 ms.
- `lan_ip_is_never_loopback`, `peer_host_is_parsed_without_dns`.

#### In-game results, AR-2 Darter, 2.22.0.154258

**What worked.** The owner watched the stream in ATAK over Tailscale on two phones at once. The picture is round and follows the turret.
- The last session ran from 20:31 to 20:40 with one ffmpeg start and a steady 15 fps.
- `tick_ms_avg` was about 1 ms, with a maximum of 74 ms.
- The game ran mostly at 50 to 110 fps.
- The aspect, the LAN URL, the lifecycle and the hidden controls held throughout.

**Skids in the picture.** The Darter's landing skids filled the top of the frame when the player was not in the gunner view.
- **Position:** the camera was at `PiP0_pos`, the same point the engine uses for the Darter's turret optics (`memoryPointGunnerOptics`).
- **Direction:** it came from the memory point pair, which did not match the turret (see the next item), and the skids are above that point.
- **Exterior model:** the engine does not draw the vehicle's exterior in its own internal views, but a scripted camera does. No generic mechanism to hide it from one scripted camera is known (see Pose and zoom).
- **What changed:** following the owner's decision, nothing is offset. The pose is now the engine-defined one for the source, with the turret's real direction. Whether skids still show at the angles where the engine's own view does not show them is the first check of the test plan.

**Turret direction.**
- **What was seen:** the turret had been told `lockCameraTo [sphere, [0]]`, yet the sphere was at the left of the frame, not the centre.
- **What it means:** our camera, built from the memory point pair, was not looking where the turret looked. Three explanations remain open:
  - the pair does not follow the turret animation outside the gunner view;
  - the lock did not take effect on turret `[0]`;
  - these are the wrong points.
- **What changed:** the direction now comes from `weaponDirection`, which is the turret's real aim whatever the cause. The `turret_check` angles in the log tell the causes apart on the next run:
  - a large memory angle means the pair does not follow the turret or is the wrong pair;
  - a large lock angle means the lock did not take effect.

**Texture size.** Covered under Aspect above.

**The long freeze.** From 20:15:40 to 20:19:42 `keepalive` rose from 57 to 631 and `repeat` grew, while ticks kept coming. The conclusion is that the single-player game was paused.
- The test script logs every `sleep 5`, but its lines arrived at 20:15:21, 20:15:40, 20:17:24 and 20:19:42: gaps of 19, 104 and 138 s.
- `sleep` counts simulation time, which stops in the single-player pause menu, so the gaps are pauses. In the same samples the game ran at 100 to 124 fps, typical of a menu.
- EachFrame kept firing, but with the scene paused the texture was not renewed, and the keepalive held the RTSP session as designed. ATAK then shows a still picture, which is correct while the game is paused.
- The pause menu (display 49) is now one of the displays that get a hidden control. Whether that renews the texture during the pause is not verified; nothing moves then anyway.

**Tick maximum.**
- **Where it came from:** in the last session `tick_ms_max` was 0.81 ms at 2.5 s of uptime and 74.39 ms by 31 s.
- **Why it is lock wait:** `lock_ms_max` was the same 74.39 ms, while `hold_ms_avg` was 0.35 ms. The time went in waiting for the engine's graphics lock, not in our copy.
- **What fell in that window:** the script's `uas:r2t_read` at 20:31:46, whose blocking map stalls the GPU, and the player leaving the terminal. The first run's 44 ms maximum fell inside the pause window.
- **Why it stays:** the wait is inside `RVExtensionGLock`, which has no non-blocking form, so there is no cheap way to avoid it.
- **What changed:** the status now has `hold_ms_max`, so the next run shows whether any slow tick is our own work.

**Vision modes.** They stayed at 0 in every sample; NVG and thermal remain unverified.

#### In-game results, per-source version, AR-2 Darter, 21:10 to 21:13

**What worked.**
- **Turret, terminal closed:** with the turret locked on the sphere, the sphere was dead centre in the feed and `turret_check` stayed at `[0,0]`. It briefly read `[1.3,22.7]` while the lock was being changed.
- **Driver view, from inside:** the ground framing matched the screen.
- **PiP quality:** confirmed as what sets the texture size (see Aspect).

**Fixed after this run.**
- **PiP change dropped the viewer.** At 21:13:02 the output size changed and ffmpeg restarted, and ATAK did not reconnect. The output is now always 1024x576.
- **Pause dropped the viewer.** Ticks stopping stopped ffmpeg after 3 s, with the same effect on ATAK. The last frame is now held for 5 minutes (`paused_no_ticks`).
- **Airframe in the wrong place in the driver view.** The screen showed the skids at the top, while the feed showed the camera ball at the left and a rotor arm.
  - **What was measured:** the distance from the engine view to the config point varied from 0.13 to 0.68 m while flying. In model space it moved backwards as the UAV flew forwards, from y = +0.05 to y = −0.57 m.
  - **What it suggests:** a frame offset between where positions are read and where the UAV is drawn. That is consistent with the inference, but not proven: the speed was not logged.
  - **What changed:** the camera is now attached at the point, and `pos_check` measures the ratio to one frame of flight on the next run.
- **Driver direction 15° off outside the view.** The engine driver view and the `pip_pilot` memory pair differed by 15.0 to 15.1° throughout.
  - **What changed:** the driver direction is now the body's forward axis turned by the view class's `initAngleX`/`initAngleY` (0 on the Darter), which is the generic definition of a driver view.
  - **Inferred, not seen:** that the pair is pitched 15° relative to the body. The model is binarized and its memory points could not be read; `driver_check` confirms it on the next run.

**Cost at 2048x2048 (PiP Ultra).**
- **Our share on the game thread:**
  - At 512x512, `hold_ms_avg` was about 0.4 ms per captured frame.
  - After the switch to 2048x2048, it was about 5 to 6 ms per captured frame, worked out from the running averages between ticks 2058 and 2648 (0.51 to 1.58 ms).
  - That is 75 to 90 ms per second at 15 captures per second. It includes the script's `r2t_read` (42 ms) and screenshot; the 798 ms `tick_ms_max` is the screenshot.
- **The frame rate:** it was already 52 to 73 fps at 512x512 from 21:11:37 onwards, before the switch, and 47 to 64 fps at 2048x2048. So the fall from about 80 to 50 fps is not mainly our readback. The engine rendering the camera at 4 times the pixels, and the flight itself, are the other costs.
- **A GPU downscale was not added.** It would need a mip-mapped texture, a typed view and `GenerateMips` on the engine's device context, under its lock. That is not simple enough to add untested in game.
- **Recommendation:** the PiP quality level that gives 1024x1024, the stream's own size. The texture-size notice tells the player when the setting is larger.
- **WARP reference:** 0.27 ms at 512², 1.1 ms at 1024² and 4.4 ms at 2048² per captured frame.

**Not tested yet:** the turret view from inside, the Greyhawk, NVG and thermal.

#### In-game test plan (changes after 21:13 only)

**Preparation, with Arma closed:** copy `target/release/armatak.dll` over `armatak_x64.dll`. Watch the stream in ATAK throughout.

1. **PiP change mid-stream.**
   - While publishing, change Options, Video, PiP quality from Low to Ultra and back.
   - Expected: ATAK keeps the same session without a reconnect, and `ffmpeg_starts` stays 1. `out=1024x576` throughout, with `detail=limited_by_source_upscaled_x2.00` at Low and `full` at Ultra. Each change brings its notice once.
2. **Pause.**
   - Press Escape for 60 s, then resume.
   - Expected: `state=paused_no_ticks` during the pause, ATAK shows the still picture and resumes live without reconnecting, and `ffmpeg_starts` stays 1.
3. **Stop still immediate.**
   - Disconnect the UAV while paused or live.
   - Expected: `uas:r2t_status` shows `state=stopped` at once, and ATAK loses the stream.
4. **Driver view position.**
   - Fly the Darter forward at speed in the driver view, then close the terminal.
   - Expected: the skids, camera ball and rotor arms appear in the feed where they appear on screen.
   - The log's `pos_check` ratio is near 1 if the earlier 0.13 to 0.68 m was one frame of lag.
5. **Driver direction.**
   - Enter and leave the driver view.
   - Expected: the feed does not jump by 15°, and `driver_check` is near 0 while inside.
6. **Not yet covered, still to test:**
   - the turret view from inside, compared with the screen, at the three zoom steps;
   - the same steps on a Greyhawk;
   - NVG and thermal.

The Windows x64 release DLL and four HEMTT development PBOs built successfully. HEMTT handed off to Steam. The Arma 3 launcher opened, and no game mission was observed. The workspace-wide formatting and strict Clippy gates have outstanding baseline findings. Cargo LLVM coverage is pending on a host with the instrumentation tool installed.

## KLV metadata, stage 1 (the building blocks)

`src/klv` adds MISB ST 0601 metadata, carried in MPEG-TS as synchronous KLV (ST 1402). This section covers the building blocks and the synthetic experiment tool; the game feed is described in "KLV in the UAV feed" below.

- `st0601.rs` encodes a UAS Datalink Local Set. The 16-byte UL key comes first, then BER lengths, then tag 2 (the timestamp). The tag 1 checksum comes last. Values outside their range are clamped. Lost values are written as the error value. The tags written are 2, 3, 4, 5, 6/90, 7/91, 10, 11, 13–25, 26–33 (offset corners, only while every corner is within 0.075° of the centre), 82–89 (full corners), 56, 59 and 65 (version 19). The HAE tags 75 and 78 are not sent (see below).
- `mpegts.rs` muxes H.264 Annex B and KLV into one transport stream: video on PID 0x100, KLV on PID 0x101 with stream_type 0x15, and the PMT on 0x1000. It writes a PCR on the video PID. Each KLV unit is a PES with stream_id 0xFC and an ST 1402 AU cell, and it uses the same PTS as its video frame. The PMT holds the `KLVA` metadata_descriptor and a metadata_STD_descriptor.
  - Limitation: the PCR goes only in the first packet of each frame, so below 10 fps, or in the 400 ms keepalive, the PCR interval is over the 100 ms of ISO/IEC 13818-1.
- `srt.rs` is a minimal SRT caller (HSv5 with a stream id, live mode, ACK/ACKACK, NAK retransmission, keepalive and shutdown) used to publish the TS to MediaMTX. It needs no new crate.
- UDP datagrams carry 6 TS packets (1128 bytes), which keeps them under 1200 bytes. SRT payloads are at most 1184 bytes.

In the experiment tool the geometry treats the ground as a flat tangent plane around the target. The sensor angles come from the line of sight in the body frame. The frame centre and corners come from rays intersected with the ground, which is accurate enough for an orbit of a few kilometres.

### Experiment tool

The tool is an ignored test. It draws a 1024x576, 15 fps picture with a UTC clock and a frame counter, encodes it with ffmpeg (libx264), and writes KLV for a drone that circles a target:

```sh
ARMATAK_KLV_SRT=127.0.0.1:8890 ARMATAK_KLV_PATH=klvtest \
ARMATAK_KLV_EUD=<eud-ip>:5600 ARMATAK_KLV_TARGET=39.9,25.1,100 \
ARMATAK_KLV_SECONDS=60 \
cargo test --lib klv::experiment::tests::klv_experiment -- --ignored --nocapture
```

| Variable | Meaning |
| --- | --- |
| `ARMATAK_KLV_SRT` | MediaMTX SRT address; publishes as `publish:<path>` |
| `ARMATAK_KLV_PATH` | MediaMTX path (default `klvtest`) |
| `ARMATAK_KLV_UDP` | Optional plain UDP destination for the server |
| `ARMATAK_KLV_EUD` | Optional UDP destination for an EUD, sent at the same time |
| `ARMATAK_KLV_TARGET` | `lat,lon,ground_msl` of the orbit centre |
| `ARMATAK_KLV_RADIUS`, `ARMATAK_KLV_HEIGHT` | Orbit radius and height above ground, in metres |
| `ARMATAK_KLV_SECONDS` | Run time (default 60) |
| `ARMATAK_KLV_RECORD`, `ARMATAK_KLV_EXPECT` | Write the TS that was sent, and a CSV of the expected values |
| `ARMATAK_FFMPEG` | ffmpeg path, if it is not on `PATH` |

`klv_roundtrip_own_mediamtx` starts a separate MediaMTX on free ports from `ARMATAK_TEST_MEDIAMTX`. It publishes for 10 s over SRT and reads back over SRT. It checks that the RTSP SDP announces `smpte336m`, that the readback holds stream_type 0x15 with `KLVA`, that the KLV bytes are identical, and that every KLV PTS inside the video range equals a video PTS. Set `ARMATAK_KLV_OUT` to keep its files.

### Validation results (2026-12-28)

- ffprobe on a 6 s recording shows `h264` 1024x576 and `klv` (`KLVA`, stream_type 0x15). All 90 KLV PTS are identical to the video PTS. The largest datagram is 1128 bytes.
- Round trip through a separate MediaMTX: 150 frames were sent, with 6 SRT retransmissions. The SDP has `SMPTE336M/90000`. The readback had 118 KLV units, all byte-identical. 116 of 116 inside the video range shared a video PTS.
- An independent ST 0601 decoder, with the checksum enforced, decoded all 90 offline packets and all 118 readback packets. Every field was within quantisation of the expected CSV. The unit tests also reproduce the worked examples from the standard.
- Short check on the development server's `klvtest` path: 150 frames were published with no retransmissions. The SRT readback showed `h264` and `klv`/`KLVA`. All 55 video frames read back had a KLV unit with the same PTS.

## KLV in the UAV feed

The published UAV camera carries MISB ST 0601 metadata for every frame. Each frame's metadata is measured in the game-thread tick that copies that frame.

### What ATAK reads (ATAK CIV 5.5.1.10 source)

- **Player.** `VideoDropDownReceiver` hands each feed to PAR's `pgscmedia` library, which is built on FFmpeg 7.1.1. It opens the first video track, the first audio track and the first KLV track, unless the feed has `ignoreEmbeddedKLV` (`VideoDropDownReceiver.java:1234-1261`).
- **RTSP works.** The library's FFmpeg build has an RTP handler for `smpte336m` (RFC 6597) that hands each RTP payload over as one KLV packet, so every KLV unit must fit in one RTP packet. RTSP carrying MP2T would work too.
- **MPEG-TS.** Both synchronous KLV (0x15, `KLVA` metadata descriptor, ST 1402 AU cell removed) and asynchronous KLV (0x06, `KLVA` registration) are accepted.
- **SRT does not fit.** ATAK's SRT feed passes only the host, port and passphrase to the player (`VideoDropDownReceiver.java:1172-1188`). It cannot select a MediaMTX path, so it is not used.
- **Tags used.**
  - The sensor marker comes from tags 13, 14 and 15. ATAK treats tag 15 as MSL and converts it to HAE with EGM96. Tag 4 is the marker title, and the marker UID is `tag10_tag3`.
  - The SPI comes from tags 23 and 24. Its height comes from DTED, or from tag 25 when "Prefer KLV Frame Center Elevation" is set.
  - The four corners drive the video overlay ("extrude"). ATAK 5.5 does not draw the map footprint polygon.
  - At most one marker update every 66 ms.
- **No HAE tags.** Tags 75 and 78 are not sent. Without them ATAK converts tag 15 itself, and the SPI uses DTED or tag 25. The game's terrain is not the real terrain, so the frame centre and corners from the game are the reference, and ATAK's DTED height of the SPI can differ.

### Transport and address

- The extension encodes with ffmpeg (libx264, FLV on a pipe), muxes MPEG-TS with synchronous KLV itself, and publishes it to MediaMTX over SRT: `127.0.0.1:8890`, stream id `publish:<path>`. The path comes from the stream URL.
- **Datagram size.** Each SRT datagram carries 6 TS packets: 1128 bytes of payload, 1172 bytes with the IP, UDP and SRT headers, within a 1280-byte MTU.
- **Address announced to ATAK.** The address is unchanged: `rtsp://<LAN IP>:8554/<path>` with `rtspReliable=1` (RTSP over TCP). MediaMTX serves it as H.264 plus an `SMPTE336M/90000` track. Existing RTSP viewers of that URL keep working.
- **No SRT.** When MediaMTX does not answer on SRT, the extension falls back to its RTSP publish without KLV. The status shows `klv=rtsp_fallback`; with KLV it shows `klv=srt`.
- **What the user does in ATAK.**
  - Open the feed of the UAV as before.
  - Leave "ignore embedded KLV" off.
  - To see the footprint on the map, use the video's extrude button.
  - For the SPI height to follow the game's terrain, enable "Prefer KLV Frame Center Elevation".

### Fields

| Tag | Value | From |
|---|---|---|
| 2 | UTC of the tick that copied the frame | system clock in that tick |
| 3, 4, 59 | callsign | the mod's callsign of the UAV |
| 10 | platform type | `displayName` of the UAV |
| 11 | `EO`, `EO NV` or `IR` | vision mode of the published source |
| 5, 6/90, 7/91 | heading, pitch, roll | `vectorDirVisual` and `vectorUpVisual` of the UAV |
| 13, 14, 15 | sensor position and altitude (MSL) | camera attach point, ASL |
| 16, 17 | HFOV and VFOV of the 16:9 picture | the camera's zoom: HFOV = 2·atan(f·16/9), VFOV = 2·atan(f) |
| 18, 19, 20 | sensor azimuth, elevation and roll relative to the platform | the camera direction and up in model space |
| 21, 22 | slant range, target width | sensor to frame centre |
| 23, 24, 25 | frame centre | `terrainIntersectAtASL`, or sea level over water |
| 26–33, 82–89 | corners, upper left first, clockwise | the same, along the four frustum edges, up to 20 km |
| 56 | ground speed | `velocity` |

- **Camera source.** The values are always those of the camera whose picture the path carries: driver, turret, or for the UAV's own path whichever camera it follows at that frame.
- **Positions.** World positions are converted with the mod's map converter (`armatak_client_fnc_convertClientLocation`), sampled at three map corners when the stream starts and applied in Rust in double precision. Every converter in `addons/main/functions/map` is linear.
- **Corners off the ground.** Without a terrain hit (sky) the centre or the corners are left out.

**Script side.** With KLV on, `uas:r2t_tick` answers `OK due` instead of copying. The EachFrame handler then measures the frame and calls `uas:r2t_tick_klv` with 37 numbers in the same frame. So every copied frame carries its own metadata, and the metadata costs nothing on frames that are not copied.

**Pairing.** The encoder takes one frame in and gives one access unit out (`-bf 0`, zerolatency, FLV timestamps), so the Nth access unit is the Nth frame. The muxer writes the KLV unit with the PTS of that access unit. During a pause the re-sent frame keeps its own metadata, including its time.

### Validation (2026-12-28)

All on our own MediaMTX on free ports.

- **Pairing test** (`klv_frames_pair_through_own_mediamtx`, ignored, `ARMATAK_TEST_MEDIAMTX`). 158 frames went in; each picture's gray level and KLV heading both encode its frame number.
  - **RTSP, read as ATAK's library reads it:** the SDP has `SMPTE336M/90000`. All 119 KLV RTP packets were each one whole ST 0601 packet with a valid checksum. 118 of 119 had the timestamp of a video access unit; the last one fell at the edge of the capture window.
  - **SRT readback:** stream_type 0x15 with `KLVA`. 60 of 60 decoded pictures had a KLV unit at their PTS, and picture and KLV agreed on all 60. The 24 extra KLV units came before the first picture, because a new reader gets video from the next IDR.
  - **Independent ST 0601 decoder, checksum enforced:** decoded all 84 readback packets. Every value was within quantisation of what was sent. The largest errors were 0.003° in heading, 4·10⁻⁸° in position, 0.07 m in altitude and 0.0006° in FOV.
- **Size change with KLV** (`source_size_change_keeps_the_same_reader_with_klv`). One reader received 180 frames at 1024x576 through 512², 2048² and 1024² sources. It ended clean, with one ffmpeg and `klv=srt` throughout.
- **Pause with KLV** (`paused_ticks_keep_the_same_reader_with_klv`).
  - One reader received 194 frames over 15.1 s across a 7 s pause, with one ffmpeg.
  - During the pause, 16 KLV units over 6.5 s of PTS carried the time of the last frame. The PTS kept increasing.
- **Unchanged tests.** The RTSP-only `source_size_change_keeps_the_same_reader` and `paused_ticks_keep_the_same_reader` still pass.
- **Unit tests.** Two capture tests on WARP: metadata stays with the copied frame through late readback, and with KLV a plain tick never copies.

### In-game test plan

1. Fly a UAV with a turret over land, connected and published as usual. In `armatak.log` the start line should read `KLV true`, and the status line `klv=srt`.
2. In ATAK, open the feed. The sensor marker titled with the callsign and the SPI should appear. The extrude button should show the picture on the map.
3. **Record the KLV.** On the PC, for 20 s:
   ```sh
   ffmpeg -f data -i "srt://127.0.0.1:8890?streamid=read:<path>&mode=caller&latency=120000" -map 0 -c copy -t 20 -f data uav.ts
   ```
   Decode its KLV with any ST 0601 decoder.
4. **Record the game state in the same 20 s.** In the debug console, while in the gunner view, hover still, then run once a second:
   ```sqf
   private _u = getConnectedUAV player;
   diag_log [systemTimeUTC, (getPosASL _u) call armatak_client_fnc_convertClientLocation, getDir _u, screenToWorld [0.5, 0.5], getTerrainHeightASL (screenToWorld [0.5, 0.5])];
   ```
   Convert `screenToWorld` with the same function.
5. **Compare** the KLV units nearest in tag 2 to each log line. Measure the error of each value against its limit:

   | Value | Limit | Why |
   |---|---|---|
   | sensor position | ≤ 2 m | the attach point is not the UAV origin |
   | altitude | ≤ 2 m | same |
   | heading | ≤ 0.1° | |
   | frame centre | ≤ 1 m in position, ≤ 1 m in height | measured on a still hover |

   Then turn the turret and zoom. Corner 1 must stay at the picture's upper left, and HFOV/VFOV must follow the zoom at a ratio of 16:9 in their tangents.
6. **Repeat in three cases:** a pause (Esc for 10 s: the tag-2 time must hold), a PiP quality change (the reader stays), and the driver camera (the angles relative to the platform go to the fixed driver direction).

## Driver and turret cameras

In game the feed always showed the turret, even from the driver seat: nothing changed the source after the stream started. Both cameras are now published, one RTSP path each, and ATAK's Switch Camera button moves between them.

### How the ground station switches (observed)

- **Per component.** The ground station keeps one URI per camera component (100 to 105) and stream, taken from that component's `VIDEO_STREAM_INFORMATION` (269), and one HFOV/VFOV per component from its `CAMERA_FOV_STATUS` (271).
- **Switch Camera.** The button appears once two components announce a URI. A press sends `MAV_CMD_VIDEO_STOP_STREAMING` (2503) to the old component, `MAV_CMD_VIDEO_START_STREAMING` (2502) with param1 = stream to the new one, and `MAV_CMD_REQUEST_VIDEO_STREAM_STATUS` (2505).
- **Same URI, same picture.** The picture changes only when the new component announces a different URI. Both components used to announce the same URI, so the button was shown but the picture never changed. That is the cause of the in-game report.
- **No URI.** Without a MAVLink URI, the marker's `videoUrl` is used.
- **Seen in game.** `armatak.log` on 2026-12-28 at 22:04:41 to 22:04:42 and at 22:13:56 records 2503 to component 100, then 2502 to component 101 with param1 = 1, from the EUD.
- **Core ATAK** (`VideoMapItemController`, ATAK CIV source). The sensor marker UID is `tag10_tag3` and reuses a CoT marker with that UID. Each feed gets its own SPI. Both camera paths can therefore carry the same callsign and platform tags (3, 4, 10): there is one aircraft marker and one SPI per open feed.
- **Unknown.**
  - Whether two EUDs on one UAV each send 2502 for their own choice. One EUD was seen.
  - Whether a picture-in-picture view opens the other URI by itself or needs the user.
  - Whether the 2502 to component 100 at 22:04 was the initial selection or a press.

### Design: one path per camera

| Path (UAV URL `…/uas1`) | Player in the driver seat | Player in the gunner seat | Player in neither seat |
|---|---|---|---|
| `…/uas1_driver` | driver view | driver view | driver view |
| `…/uas1_turret` | turret view | turret view | turret view |
| `…/uas1` (video CoT, old registrations, mDNS) | driver view | turret view | the last seat held; the turret before any |

- **What each path carries.** Each path carries the picture of its camera and the KLV of that same camera. The picture is the engine's driver or turret view, as before: `fnc_cameraPose` per source, no offsets, no per-model framing.
- **The UAV's own URL.** `…/uas1` keeps working for anyone who registered it and for the video CoT. It is a mirror (`uas:r2t_cam_mirror`): a session with its own encoder that publishes the already converted frames, with their KLV, of the camera it follows. It costs no third render and no game-thread copy. A seat change switches what it follows. Its readers stay connected: the same encoder, size and server session, and one ffmpeg.
- **MAVLink.**
  - Component 100 ("<callsign> Driver") announces `…/uas1_driver`, and component 101 ("<callsign> Turret") announces `…/uas1_turret`.
  - Each announces the real 1024x576 at 15 fps, and its own attitude, HFOV/VFOV and frame centre in `MOUNT_ORIENTATION`, `CAMERA_FOV_STATUS`, `CAMERA_INFORMATION` and `VIDEO_STREAM_INFORMATION`.
  - A camera's own path is announced only once its session reports `running`, so an announced path gives a picture when opened. Until then, and for a UAV this PC does not publish, the component announces the UAV's URL.
- **No turret.** A UAV without a turret publishes the driver view on `…/uas1`. Only component 100 is announced, with that URL.
- **Both cameras render all the time.** Rendering only the camera that has a viewer was rejected for these reasons:
  - There is no reliable viewer signal. Core ATAK and the inset send nothing when they open a URL, and 2502 comes per EUD.
  - Each URL is announced to the EUD and may be opened at any moment, and it must then show a picture without anyone doing anything in game.
  - The cost of the second camera is measured below.
- **The MediaMTX server.** It needs no change. The owner's configuration accepts any path (`all_others`).

### Defects fixed

- **Discovery is not a selection.**
  - `MAV_CMD_REQUEST_CAMERA_INFORMATION` (521), `REQUEST_VIDEO_STREAM_INFORMATION` (2504), `REQUEST_VIDEO_STREAM_STATUS` (2505) and `REQUEST_MESSAGE` (512) answer for the component addressed. Component 0 or 1 means every camera.
  - None of them changes the selection. Only 2502 records it, and the log reads `MAVLink camera selected`.
  - What a path shows never depends on the selection.
- **The driver component reports the driver camera.** Component 100 used to send the body attitude with the turret's FOV (`armatak_uas_fov`). It now sends the driver camera's own attitude, FOV and frame centre, measured from the same pose the stream renders (`fnc_cameraMavlink`). Component 101 does the same for the turret.
- **`MOUNT_ORIENTATION`.** The pitch used to be written into the roll field. The fields are now roll, pitch and yaw relative to the heading, plus the absolute yaw.
- **Format.** Stream and camera information used to advertise a hard-coded 1280x720 at 30 fps. They now advertise what is published, 1024x576 at 15 fps, or 0 (unknown) when this PC does not publish.

### Script and extension interface

- **`uas:send_uas_system`.** It accepts four values after the 26 old fields:
  - `[width, height, fps]`;
  - a driver block, `[uri, pitch, yaw, roll, hfov, vfov, hasCentre, lat, lon, altMsl]`;
  - a turret block in the same form, or `[]` when there is no turret;
  - optionally the ground velocity `[north, east, down]` in m/s.

  A script that sends only the 26 fields keeps the old behaviour: one shared URI, the body attitude for component 100 and the gimbal values for component 101.
- **Sessions by key.**
  - `uas:r2t_cam_publish [key, r2tName, fps, url, w, h, srtPort, transform, callsign, platform]` starts one capture session. An SRT port of 0 means video only.
  - `uas:r2t_cam_mirror [key, fps, url, w, h, srtPort, transform, callsign, platform]` starts a mirror.
  - `uas:r2t_cam_follow [mirrorKey, sourceKey]` sets what a mirror follows.
  - `uas:r2t_cam_status [key]` and `uas:r2t_cam_stop [key]`.
  - `uas:r2t_stop` stops every session.
  - Up to 4 sessions run at a time. The old single-session commands still act on the key `""`.
- **Per frame.**
  - `uas:r2t_cam_tick [keys]` answers `OK due=drv,tur` and takes the mirror's tick.
  - The script then measures only the due cameras and calls `uas:r2t_cam_capture [[key, values37 or []], ...]`.
  - Every due texture is copied under one graphics lock, each with its own metadata.
- **Mod keys and names.** `drv` and `tur` render `armatakuasdrv` and `armatakuastur`; `base` is the UAV's URL. All of them start, or none does: on any refusal all sessions stop and the start is retried after 10 s. The KLV fallback to video only also applies to every session together.
- **Seat changes.** They are logged as `UAV camera seat path: driver -> turret (seat GUNNER)`. Each session's state changes are logged separately, and the 30 s status logs one line per session.

### Cost

- **Encoder thread.** ffmpeg 8.1 `-benchmark`, 600 frames of 1024x576, libx264 ultrafast, zerolatency, `-bf 0`, `-g 30`:
  - Single thread: 2.78 s of CPU, against 0.41 s for the source and pixel conversion alone. That is about 4 ms of CPU per frame, or about 6% of one core at 15 fps, per encoder.
  - With default threads, the wall time was 0.8 s.
  - The design runs three encoders for a UAV with a turret: about 18% of one core in total.
- **Conversion.** Each capture session also converts its texture: 6.7 to 9 ms per frame for a 1024² texture (`convert_cost`, above), about 12% of one core each. The mirror converts nothing; it copies the 2.4 MB frame.
- **Game thread.** One 1024² texture copy costs 1.1 to 1.2 ms on WARP. Two cameras cost twice that, under a single lock: `both_cameras_capture_under_one_lock` counts one lock per frame for both.
- **Total per second.** Two copies at 15 fps cost about 33 ms of game-thread time per second, against about 17 ms for one camera. At the 512² texture of the owner's PiP setting, a copy is 0.3 ms.
- **Not measured.** The GPU cost of the second render-to-texture in game.

### Tests

- **Components** (`src/uas/cameras.rs`, 137 lib tests in total):
  - `each_component_announces_its_own_uri_and_format`: component 100 announces `uas1_driver` and 101 announces `uas1_turret`, at 1024x576 and 15 fps.
  - `driver_component_reports_the_driver_view_never_the_turret`: the driver's FOV, attitude and frame centre, never the turret's.
  - `discovery_never_counts_as_a_selection`: 521, 2504, 2505 and 512 leave the selection alone, and 2502 sets it.
  - `uav_without_turret_announces_only_the_driver`.
  - `older_script_keeps_one_shared_uri`.
  - In `payload.rs`, `parses_camera_views_after_the_base_fields`.
- **`both_cameras_capture_under_one_lock`** (WARP):
  - Two capture sessions and a mirror, on two textures.
  - One lock per frame.
  - A second capture in the same frame answers `OK skip`.
  - Each session copies its own texture.
  - The mirror is ticked every frame and reads nothing.
- **`mirror_switch_keeps_every_reader`** (ignored, `ARMATAK_TEST_MEDIAMTX`). This is the mod's layout on our own MediaMTX: `camdrv` is gray 60 with KLV heading class 1, `camtur` is gray 200 with class 5, and `cambase` is the mirror. Three readers run for 12 s, and halfway through the mirror switches from the driver to the turret.
  - **Results, three runs:**
    - Every reader ended clean with 172 to 177 frames.
    - The driver and turret readers only ever saw their own picture.
    - The mirror reader saw only the driver picture before the switch and the turret picture after it, without reconnecting. The test allows at most 2 mixed frames at the cut.
    - Each session had one ffmpeg with `klv=srt`.
    - On the mirror's RTSP path, as ATAK's library reads it, the SDP has `SMPTE336M`. Every KLV unit was valid, about 30 driver units and then 76 to 87 turret units, with no turret unit before the switch and no driver unit after it.
  - **Test setup fix.** A session reports `running` when its ffmpeg is up, a moment before MediaMTX has the path. A reader opened in that moment got 404, so the test now waits for DESCRIBE to answer 200. ATAK retries on its own.

### In-game test plan

1. **Start.** Take a UAV with a turret (AR-2 Darter), connected, with the usual local `rtsp://…/uas1` URL. In `armatak.log` the start line should list the paths `driver …/uas1_driver`, `turret …/uas1_turret` and `seat camera …/uas1`, and `KLV true`. Within a few seconds, each of the sessions `drv`, `tur` and `base` should log the state `running`.
2. **Switch Camera.** In UAS Tool, open the video. Switch Camera should now be shown. Each press should change the picture between the driver view and the turret view, and the log should show `MAVLink camera selected: … component 100` or `101`. The HFOV/VFOV shown should change with the camera.
3. **Seats.** With the old `uas1` feed open in ATAK's video player:
   - Take the driver seat: the feed changes to the driver view within a frame, and the log shows `seat path: turret -> driver`.
   - Take the gunner seat: it changes back.
   - Leave both seats (for example, close the terminal): it keeps the last view.
   - The player must not reconnect at any point.
4. **Both feeds at once.** On a second EUD or in the inset, open `uas1_driver` and `uas1_turret` while switching and changing seats. Neither may drop or change picture.
5. **KLV per camera.**
   - Open `uas1_driver`, then `uas1_turret`. Each should place the SPI where its own camera looks.
   - Record each path for 10 s as in the KLV test plan, and check tags 18 to 20 and 16 to 17. The driver path should be near the fixed driver direction and FOV, and the turret path should follow the turret and its zoom.
6. **Kept from before.** Change the PiP quality: all readers stay. Pause for 10 s: all paths resume without reconnecting. The output stays 1024x576.
7. **Cost.** Compare the game fps and `tick_ms_avg` of `drv` and `tur` with the one-camera runs above (about 1 ms).
8. **No turret.** Connect to a UAV without a turret. Only `…/uas1` is published, it shows the driver view, and UAS Tool shows no Switch Camera.

### Not verified

- Nothing of this was run in game: the switch from ATAK, the seat changes, and the GPU and frame cost of the second render.
- With two EUDs, who selects what. The paths do not depend on it.
- Whether the inset widget opens the other camera by itself.
- `currentVisionMode` per camera. Each camera has its own effect, but the open question from the single-camera version still applies.
- The old single-session commands are kept but no longer used by the mod.

## Altitudes, the footprint and duplicate markers

### Altitudes

- **Position altitude.** `fnc_extractClientPosition` now returns the height above sea level (`getPosASL`). It used to return `getPos`, the height above the surface below the unit, and MAVLink sent that as `alt` (MSL).
  - The bad value made UAS Tool place the UAV below the ground. A UAV 239 m above ground on 965 m terrain was sent as 239 m MSL.
  - KLV already used heights above sea level, so KLV and MAVLink now agree.
- **What depends on it.**
  - MAVLink `alt` in GLOBAL_POSITION_INT, GPS_RAW_INT and VFR_HUD.
  - The home altitude: `alt - rel_alt`, the ground height, in the script and in `state.rs`.
  - The flat image point in `cameras.rs`, also `alt - rel_alt`.
  - The CoT `hae` of the EUD, GPS, marker, enemy, digital pointer, sensor-target and UAS CoT messages.
  - Every caller reads the value once. None of them adds or subtracts the terrain again.
- **Other altitudes.**
  - `relative_alt` stays the height above the ground under the UAV.
  - The legacy image altitude (`fn_extract_uas_camera_data`, and the fallback in `fnc_updateMavlinkBroadcast`) is now the ground point above sea level.
  - The UAS CoT `hal` is unchanged.
  - Drawings (`fn_draw_*`, `fn_report_marker`) still use `getPos`.
- **Geoid.** MAVLink `alt` and KLV tag 15 are MSL, and ATAK and UAS Tool convert them to ellipsoid heights with EGM96. CoT `hae` is an ellipsoid height, but the mod sends the height above sea level there, with no geoid model anywhere in the project.
  - On the Altis mapping (39.9 N, 25.24 E) the EGM96 geoid is +40.4 m, so ATAK shows CoT positions 40 m too low.
  - Elsewhere the error ranges from about −105 m to +85 m.

### Footprint from the MAVLink values

The field-by-field audit of the MAVLink telemetry is in [mavlink-telemetry.md](mavlink-telemetry.md).

`telemetry_tests::pinhole_footprint_from_mavlink_matches_the_klv_corners` checks that a ground station can rebuild the KLV footprint from MAVLink alone. It models a pinhole camera from plain geometry:
- the camera sits at the GLOBAL_POSITION_INT position, `relative_alt` above flat ground;
- it is oriented by the CAMERA_FOV_STATUS quaternion (NED, looking along x, picture right along y);
- its corner rays are x ± tan(hfov/2)·y ± tan(vfov/2)·z, cut with the ground plane.

The test compares these corners with the corners the mod writes into the KLV (tags 82 to 89) for the same view. Both sides use one metric map. The UAV is 239 m above flat ground at 965 m MSL.

| View (pitch, yaw, roll, vfov) | Corners up to | MAVLink against KLV |
|---|---|---|
| −90°, 45°, 0°, 73.7° (nadir) | 365 m | 0.006 m |
| −89°, 45°, 0°, 28.1° | 125 m | 0.008 m |
| −60°, 45°, 0°, 73.7° | 856 m | 0.008 m |
| −30°, 45°, 0°, 28.1° | 917 m | 0.008 m |
| −45°, 200°, 10°, 40° | 759 m | 0.007 m |
| −50°, 300°, −25°, 60° | 2436 m | 0.005 m |
| −30°, 45°, 0°, 73.7° | top of the picture is sky | neither side has corners |

- **Nadir.** At the nadir the view axis gives no yaw. `fnc_cameraMavlink` now takes the yaw from the picture top there. Before that fix, a camera looking straight down sent yaw 0, which turned the footprint to north.
- **Real terrain.** A ground station uses its own elevation data for the real place, so its footprint on hilly ground differs from the game's terrain hits. This test covers flat ground only.
- **The Altis map is stretched.** The Altis transform maps 30720 game metres onto about 41 km, a factor of 1.34. The KLV corners, placed through the mod's map transform, therefore lie about a third farther out than corners computed in real metres from the same angles and height.

### Duplicate air markers

- **UAS Tool's marker.** Its UID comes from AUTOPILOT_VERSION: `uid2` in hex without its trailing zero bytes, then `.` and a transport id the phone assigns.
  - The mod builds `uid2` from the callsign. For "UAV-1" that is sixteen `00` bytes and `4A01`.
  - The MAVLink log line shows it as `uastool_uid=…`.
- **ATAK's KLV sensor marker.** ATAK's video player names it `tag10_tag3` (for example `AR-2 Darter_UAV-1`, type `a-f-A`). That is the second marker.
- **No mod CoT for the same UAV.** The mod sends no CoT for a UAV while it broadcasts MAVLink (`armatak_uav_mavlink_broadcasting`).
- **Matching the UIDs is not used.**
  - It cannot be done reliably, because the transport id is unknown and the separators differ.
  - ATAK would take the marker over: it blocks that UID's CoT, retypes it `a-f-A`, and removes it when the video closes.
- **Ways out:**
  - watch the feed in UAS Tool's own player;
  - open ATAK's player with a `sensor_uid`;
  - accept the second marker while ATAK's player is open.
