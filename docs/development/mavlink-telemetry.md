# MAVLink telemetry audit

This audit covers every message the UAV broadcast sends: `fnc_updateMavlinkBroadcast.sqf`, `fnc_cameraMavlink.sqf` and `src/uas/` (`packets.rs`, `cameras.rs`, `send.rs`). Each field was checked against the MAVLink common message set (mavlink.io, `common.xml`), and MOUNT_STATUS against `ardupilotmega.xml`. The separate observation path (`observation.rs`, `uas:send_observation`) is not part of the broadcast and is not covered here.

The broadcast runs from a CBA per-frame handler every 0.5 s, so the vehicle sends one burst at about 2 Hz. A burst contains:
- the autopilot (component 1): HEARTBEAT, GPS_RAW_INT, GLOBAL_POSITION_INT, ATTITUDE, VFR_HUD, SYS_STATUS, EXTENDED_SYS_STATE, AUTOPILOT_VERSION and HOME_POSITION;
- the gimbal (154): HEARTBEAT and GIMBAL_MANAGER_INFORMATION;
- each camera (100 driver, 101 turret): HEARTBEAT, CAMERA_INFORMATION, MOUNT_ORIENTATION, CAMERA_FOV_STATUS, VIDEO_STREAM_INFORMATION and VIDEO_STREAM_STATUS;
- MOUNT_STATUS, sent by the autopilot.

The same builders answer `MAV_CMD_REQUEST_MESSAGE`.

**How to read the table.** "Status" is the state before this change. Where it says *fixed*, the "Now" column gives what is sent today.
- **correct:** right unit, frame and source.
- **wrong:** a wrong value, unit, sign, frame or encoding.
- **constant:** a fixed value the game cannot supply, and the spec has no "unknown" for it.
- **unknown:** the spec's unknown value is sent.
- **missing:** the field was not sent although the game has the value.

**Game sources used in the table.**
- `pos`: `extractClientPosition`, which is `getPosASL` through the map converter.
- `ATL`: `getPosATL`; `ASLW`: `getPosASLW`.
- `dir`, `up`: `vectorDir` and `vectorUp`.
- `vel`: `velocity`, world east, north, up, in m/s.
- `gridN`: the true bearing of the map's grid north, from the map converter. It is −1.2° on Altis.
- `view`: the camera pose that `fnc_cameraPose` renders.

## Wire level

| Message | Problem | Status | Now |
|---|---|---|---|
| HOME_POSITION (242) | CRC extra 85; the definition gives 104 | wrong: every receiver drops the message | 104 |
| AUTOPILOT_VERSION (148) | fields in XML order (capabilities, versions, custom versions, vendor, product, uid); the wire order is 8-, 4-, 2-, then 1-byte fields, and the CRC extra was computed over that wrong order | wrong: dropped (bad CRC); a lenient decoder would read garbage | wire order, CRC extra 178; same capabilities, uid and uid2 |
| All the others | CRC extra and length match the definitions | correct | n/a |

The test helper `src/uas/wire.rs` recomputes each CRC extra from the definition's field list. `every_broadcast_frame_matches_its_definition` decodes every frame of a broadcast with it.

## Field table

| Message | Field | Unit | Game source | Status | Now |
|---|---|---|---|---|---|
| HEARTBEAT | type | MAV_TYPE | `isKindOf` Plane / Helicopter / else quadrotor | correct | n/a |
| HEARTBEAT | autopilot | MAV_AUTOPILOT | none | constant (ARDUPILOTMEGA, so ground stations accept the modes) | n/a |
| HEARTBEAT | base_mode | bitmap | armed: `armatak_uas_armed`, else `isEngineOn` | correct: CUSTOM_MODE_ENABLED, SAFETY_ARMED when armed | n/a |
| HEARTBEAT | custom_mode | autopilot specific | none: the game has no flight mode | constant (5 armed, 0 disarmed) | n/a |
| HEARTBEAT | system_status | MAV_STATE | armed | correct (ACTIVE / STANDBY) | n/a |
| SYS_STATUS | sensors present/enabled/health | bitmap | none | constant (GPS, z control, xy control, motor outputs) | n/a |
| SYS_STATUS | load | d% | none | constant 500, invented | 0 (the spec has no unknown) |
| SYS_STATUS | voltage_battery | mV | none | wrong: 12000 invented | UINT16_MAX (unknown) |
| SYS_STATUS | current_battery | cA | none | unknown (−1) | n/a |
| SYS_STATUS | battery_remaining | % | `fuel` × 100 | correct | n/a |
| GPS_RAW_INT | time_usec | µs | system clock | correct (UNIX epoch is allowed) | n/a |
| GPS_RAW_INT | lat, lon | degE7 | `pos` | correct | n/a |
| GPS_RAW_INT | alt | mm MSL | `getPosASL` z | correct | n/a |
| GPS_RAW_INT | eph, epv | 1E-2 | none | unknown (UINT16_MAX) | n/a |
| GPS_RAW_INT | vel | cm/s | horizontal `vel` | missing (UINT16_MAX) | horizontal speed |
| GPS_RAW_INT | cog | cdeg | direction of `vel`, true north | missing (UINT16_MAX) | course; UINT16_MAX below 0.2 m/s |
| GPS_RAW_INT | fix_type | GPS_FIX_TYPE | exact position | wrong: 2D when disarmed | always 3 (3D) |
| GPS_RAW_INT | satellites_visible | count | none | wrong: 10 invented | UINT8_MAX (unknown) |
| GLOBAL_POSITION_INT | time_boot_ms | ms since boot | extension load time | wrong: UNIX epoch ms cut to 32 bits (jumps, wraps every 49 days) | ms since the extension loaded |
| GLOBAL_POSITION_INT | lat, lon | degE7 | `pos` | correct | n/a |
| GLOBAL_POSITION_INT | alt | mm MSL | `getPosASL` z | correct | n/a |
| GLOBAL_POSITION_INT | relative_alt | mm | `ATL` z, above the ground under the UAV | correct over land; wrong over the sea (above the seabed) | `ASLW` z over water |
| GLOBAL_POSITION_INT | vx | cm/s, north | `vel` rotated to true north | wrong: it was the east component (scalar speed × sin heading) | north component |
| GLOBAL_POSITION_INT | vy | cm/s, east | same | wrong: it was the north component | east component |
| GLOBAL_POSITION_INT | vz | cm/s, down | −`vel` z | missing (0) | −vertical speed |
| GLOBAL_POSITION_INT | hdg | cdeg 0..35999 | `getDir` + `gridN` | wrong: grid north, rounded to 1° (`toFixed 0`); 359.995° gave 36000 | true north, full resolution, 0..35999 |
| ATTITUDE | time_boot_ms | ms since boot | as above | wrong (epoch) | ms since load |
| ATTITUDE | roll | rad, −π..π, right wing down positive | `dir`, `up` | wrong: `asin(up.x)`; correct only when heading north, and limited to ±90° | `atan2(−right.z, up.z)`, full range, inverted included |
| ATTITUDE | pitch | rad | `asin(dir.z)` | correct (ZYX pitch is ±90° by definition) | n/a |
| ATTITUDE | yaw | rad, −π..π | `getDir` + `gridN` | wrong: 0..2π, grid north | wrapped to −π..π, true north |
| ATTITUDE | rollspeed, pitchspeed, yawspeed | rad/s | not read | constant 0 | n/a (needs the game, below) |
| VFR_HUD | airspeed | m/s | none: no air data | constant: ground speed | horizontal speed |
| VFR_HUD | groundspeed | m/s | horizontal `vel` | wrong: the body-axis scalar `speed` | horizontal speed |
| VFR_HUD | alt | m MSL | `getPosASL` z | correct | n/a |
| VFR_HUD | climb | m/s, up | `vel` z | missing (0) | vertical speed |
| VFR_HUD | heading | deg 0..359 | `getDir` + `gridN` | wrong: grid north, 360 possible | true north, 0..359 |
| VFR_HUD | throttle | % | not read | constant (50 armed, 0) | n/a |
| EXTENDED_SYS_STATE | vtol_state | enum | none | unknown (UNDEFINED) | n/a |
| EXTENDED_SYS_STATE | landed_state | enum | `rel_alt` ≤ 1.5 m and speed ≤ 0.5 m/s | correct; speed now horizontal | n/a |
| AUTOPILOT_VERSION | capabilities | bitmap | n/a | constant: claims FTP, which the mod does not serve | n/a (kept) |
| AUTOPILOT_VERSION | uid, uid2 | n/a | callsign identity | correct content, wrong position (wire level) | n/a |
| HOME_POSITION | latitude, longitude, altitude | degE7, mm MSL | first broadcast: `pos` and `alt − rel_alt`; or DO_SET_HOME / SET_HOME_POSITION | correct content, dropped (CRC) | n/a |
| HOME_POSITION | x, y, z, approach | m NED | none | constant 0 | n/a |
| HOME_POSITION | q | quaternion | none | wrong: the current heading, which changes every send | NaN (the spec's value when heading and slope are not known) |
| MOUNT_STATUS (ArduPilot) | pointing_a, b, c | cdeg | turret view: pitch, roll, yaw relative to the heading | correct | n/a |
| GIMBAL_MANAGER_INFORMATION | time_boot_ms | ms | n/a | wrong (epoch) | ms since load |
| GIMBAL_MANAGER_INFORMATION | limits | rad | not read (turret config `minElev`, `maxElev`, `minTurn`, `maxTurn`) | constant (pitch −90..30, yaw ±180) | n/a |
| CAMERA_INFORMATION | time_boot_ms | ms | n/a | wrong (epoch) | ms since load |
| CAMERA_INFORMATION | firmware_version | encoded | none | constant 0x010100FF | 0 (unknown) |
| CAMERA_INFORMATION | focal_length, sensor_size_h/v | mm | none: a game camera has only a field of view | wrong: 2.8 / 6.4 / 4.8 invented, and inconsistent with the FOV | NaN (unknown) |
| CAMERA_INFORMATION | resolution_h/v | px | published picture, 1024×576 | correct; 0 (unknown) when not published | n/a |
| CAMERA_INFORMATION | flags | bitmap | n/a | constant: claims image capture, modes and zoom | n/a (kept) |
| CAMERA_INFORMATION | gimbal_device_id | id | 154 for the turret, 0 for the driver camera | correct | n/a |
| MOUNT_ORIENTATION (superseded, kept for older ground stations) | time_boot_ms | ms | n/a | wrong (epoch) | ms since load |
| MOUNT_ORIENTATION | roll, pitch | deg, global frame | `view` | correct | n/a |
| MOUNT_ORIENTATION | yaw, yaw_absolute | deg, vehicle / north | `view` yaw − heading, `view` yaw | wrong: grid north; yaw 0 at the nadir | true north; nadir yaw from the picture top |
| CAMERA_FOV_STATUS | time_boot_ms | ms | n/a | wrong (epoch) | ms since load |
| CAMERA_FOV_STATUS | lat/lon/alt_camera | degE7, mm MSL | the UAV `pos` | correct | n/a |
| CAMERA_FOV_STATUS | lat/lon/alt_image | degE7, mm MSL | the terrain hit of the view axis (sea surface included); else flat ground below | wrong when the axis is above the horizon: a made-up point 15 km out | flat fallback only for a downward axis; INT32_MIN when the axis does not meet the ground |
| CAMERA_FOV_STATUS | q | w, x, y, z | `view`: roll, pitch, yaw, ZYX, NED, looking along x | wrong yaw: grid north, and 0 at the nadir | true north; nadir fixed |
| CAMERA_FOV_STATUS | hfov, vfov | deg | 2·atan(tan(vfov/2)·16/9), 2·atan(`camSetFov`) | correct | n/a |
| CAMERA_FOV_STATUS | stream_id (ext) | id | n/a | missing (0, "not specific to a stream") | 1 |
| VIDEO_STREAM_INFORMATION | framerate, resolution | Hz, px | published stream, 15 fps | correct; 0 when not published | n/a |
| VIDEO_STREAM_INFORMATION | bitrate | bit/s | none: x264 without a target | 0 (the spec has no unknown) | n/a |
| VIDEO_STREAM_INFORMATION | hfov | deg (u16) | `view` | correct, rounded to 1° (the field's resolution) | n/a |
| VIDEO_STREAM_INFORMATION / STATUS | vfov (ext) | cdeg | `view` | missing | vfov in cdeg |
| VIDEO_STREAM_INFORMATION / STATUS | flags | bitmap | vision mode (`currentVisionMode`) | constant: RUNNING, thermal never set | n/a |

