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


The Windows x64 release DLL and four HEMTT development PBOs built successfully. HEMTT handed off to Steam. The Arma 3 launcher opened, and no game mission was observed. The workspace-wide formatting and strict Clippy gates have outstanding baseline findings. Cargo LLVM coverage is pending on a host with the instrumentation tool installed.
