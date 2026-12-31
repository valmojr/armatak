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

## Fixed in this change

- **Wire.** HOME_POSITION's CRC extra; AUTOPILOT_VERSION's field order and CRC extra.
- **Time.** `time_boot_ms` counts milliseconds since the extension loaded, in every message that has it.
- **Velocity.**
  - The script sends `velocity` rotated to true north as a fourth extra block, `[north, east, down]`.
  - GLOBAL_POSITION_INT `vx`, `vy` and `vz`, GPS_RAW_INT `vel` and `cog`, and VFR_HUD `groundspeed` and `climb` all come from it.
  - An older script that sends only the scalar speed still gets `vx` north and `vy` east, along the heading.
- **Attitude.**
  - Roll is `atan2(−right.z, up.z)`, which keeps its full range when inverted.
  - ATTITUDE angles are wrapped to −π..π.
  - Headings are no longer rounded to whole degrees and never reach 36000 cdeg.
- **True north.**
  - The map's grid north is rotated by `gridN` against true north: −1.2° on Altis, from the mod's own converter.
  - It is now added to the body heading, the camera yaws and the velocity.
  - The KLV `platform heading` (tag 5) still uses grid north: see "Still needs the game".
- **Nadir.** A camera looking straight down takes its yaw from the picture top. The footprint test covers this case.
- **Over the sea.** `relative_alt` is the height above the water, not above the seabed.
- **Unknowns.** The spec's unknown values replace invented ones:
  - battery voltage, satellites, camera focal length and sensor size, firmware version, and the home quaternion;
  - INT32_MIN for an image point that does not exist.
- **Fix type.** GPS fix is 3D whether armed or not.
- **Added fields.** The vfov extension in VIDEO_STREAM_INFORMATION and VIDEO_STREAM_STATUS, and the `stream_id` extension in CAMERA_FOV_STATUS.

**Kept as they were:**
- the altitude chain (alt MSL, `relative_alt` above ground, home and the flat image point at `alt − relative_alt`);
- one path per camera;
- components 100, 101, 154 and 1;
- the system id and MAVLink identity from the callsign;
- the uid and uid2 contents.

## Tests

The tests are in `src/uas/telemetry_tests.rs`, with the decoder in `src/uas/wire.rs`. Each test builds a broadcast from a script payload, decodes every frame (checking length and CRC), and checks the fields:

- `every_broadcast_frame_matches_its_definition`: all 16 message ids, system id, components 1, 100, 101 and 154.
- `altitudes_are_msl_and_above_ground`: alt 1204 m MSL and `relative_alt` 239 m, in GLOBAL_POSITION_INT, GPS_RAW_INT, VFR_HUD and CAMERA_FOV_STATUS. Home and the flat image point are at 965 m.
- `velocity_axes_follow_the_spec`: heading 30°, moving east at 10 m/s and climbing at 2 m/s gives vx 0, vy 1000, vz −200, cog 9000 and climb 2. With the scalar only, at heading 90°, vy carries the speed. Standing still gives cog UINT16_MAX.
- `attitude_ranges`: roll 170°, pitch −20°, yaw 270° → −π/2; heading 359.999° gives 0 and not 36000.
- `unknown_fields_use_the_spec_values`, `fov_status_without_ground_intersection`, `autopilot_version_identity_at_wire_offsets`.
- `pinhole_footprint_from_mavlink_matches_the_klv_corners`: see `uas-observation.md`, "Footprint from the MAVLink values".

## Measured in game

The snippet below ran for 60 s on each of two flying UAVs, on a map where `gridN` is 0. Each cell is the mean / maximum absolute error over about 119 samples.

| Quantity | Plane (`B_UAV_02_dynamicLoadout_F`, 37 to 72 m/s) | Quadrotor (`B_UAV_01_F`, up to 18 m/s) |
|---|---|---|
| altitude MSL | 0.000 / 0.000 m | 0.000 / 0.000 m |
| heading | 0.089 / 0.275° | 0.127 / 0.277° |
| velocity vector | 1.624 / 5.471 m/s | 0.497 / 3.752 m/s |
| velocity vector, old encoding | 14.138 / 42.931 m/s | 5.087 / 14.863 m/s |
| ground speed | 0.709 / 4.877 m/s | 0.249 / 3.745 m/s |
| roll, old encoding against the new one | 30.400 / 82.919° | 13.052 / 29.309° |
| turret camera yaw | not valid, see below | 0.694 / 9.400° |
| turret camera pitch | not valid, see below | 0.261 / 2.995° |

- The velocity reference is the displacement averaged over about 0.5 s, so it differs from the instantaneous velocity in a turn or while accelerating. Against the average of the two sent velocities around each interval, the mean error drops to 0.684 m/s (plane) and 0.341 m/s (quadrotor).
- The largest camera errors come from samples where the turret was slewing fast (over 100°/s).
- The plane's camera pointed along the nose in the samples, and the broadcast moved to another UAV about 6 s into that run, because the player's terminal changed UAV. Its camera rows prove nothing. The other plane rows compare engine values of the plane itself and stay valid.
- The altitude row compares two reads of the same engine value. It confirms the source, not the packet.
- The snippet recomputes the sent values in SQF. The values handed to the packet builder, from `armatak.log`, were matched with the samples by time for the quadrotor (119 sends): altitude within 0.19 m, `relative_alt` within 0.28 m, heading 0.011° median. The largest heading difference, 6.3°, comes with interpolation between samples 0.5 s apart. The unit tests cover the encoding.
- Broadcast interval in the quadrotor run: mean 500 ms, 95th percentile 509 ms, maximum 753 ms.
- The new roll has no independent reference in the snippet.

## Still needs the game

Items 2 to 4 are measured above only for `gridN` 0, so the rotation to true north is still untested in game. The nadir view and the rest of the list are not settled. The items are:
1. **ATTITUDE rates.** Whether to send them, and with which signs. The snippet logs rates differenced from the attitude; `angularVelocityModelSpace` could replace them once its axes and signs are checked against those.
2. **Velocity.** `velocity` against the differenced position, after the `gridN` rotation, on Altis and on a map with a different converter.
3. **True heading.** The sent heading against the bearing of the nose, taken from two converted points.
4. **Camera yaw and pitch.** The sent values against the turret's `weaponDirection`, taken the same way. Also the nadir case in game.
5. **`relative_alt` over the sea and over steep ground.**
6. **The landed rule.** It is compared with `isTouchingGround`.
7. **Broadcast rate under load.** Measured above in one session only. The real interval between bursts, from the `MAVLink system sent` lines in `armatak.log`. The handler asks for 0.5 s, and a frame drop stretches it.
8. **Gimbal limits.** The real turret limits against the constant ones in GIMBAL_MANAGER_INFORMATION.
9. **Thermal flag.** `currentVisionMode` per camera for the thermal flag. The KLV already carries it.
10. **KLV tag 5.** It uses grid north. KLV positions are correct, because they go through the map transform.
11. **Ground station.**
    - Whether it accepts HOME_POSITION and AUTOPILOT_VERSION now that they pass the CRC check. Until now it received neither.
    - Whether its vehicle marker UID changes as a result, because uid2 is now readable.
    - Whether it handles the NaN home quaternion and the NaN camera lens values.

### Measuring snippet

Paste this into the debug console (local exec) while the mod broadcasts a UAV. The UAV terminal does not need to be open: the snippet takes the broadcasting UAV, else the connected one. It logs one line every 0.5 s for 60 s to the RPT. Each line holds the engine value, the value the broadcast sends, and the error. At the end it logs the mean and maximum absolute error per quantity, and shows them in `systemChat`.

```sqf
[] spawn {
    private _uav = player getVariable ["armatak_uav_broadcastingUav", objNull];
    if (isNull _uav) then {_uav = getConnectedUAV player};
    if (isNull _uav) exitWith {systemChat "telemetry check: no UAV"};
    private _geo = {(_this select [0, 3]) call armatak_client_fnc_convertClientLocation};
    // True bearing from one world point to another, through the map converter.
    private _bearing = {
        params ["_a", "_b"];
        private _ga = _a call _geo; private _gb = _b call _geo;
        ((((_gb select 1) - (_ga select 1)) * cos (_ga select 0)) atan2 ((_gb select 0) - (_ga select 0)) + 360) mod 360
    };
    private _angle = {((((_this select 0) - (_this select 1)) + 540) mod 360) - 180};
    private _gridN = (missionNamespace getVariable ["armatak_uav_gridNorth", ["", 0]]) select 1;
    private _stats = createHashMap;
    private _add = {
        params ["_k", "_e"];
        private _s = _stats getOrDefault [_k, [0, 0, 0]];
        _stats set [_k, [(_s select 0) + 1, (_s select 1) + abs _e, (_s select 2) max abs _e]];
    };
    private _prev = [];
    private _t0 = diag_tickTime;
    diag_log format ["ARMATAK_TELEM start %1 %2 gridN=%3", typeOf _uav, worldName, _gridN];
    while {diag_tickTime - _t0 < 60 && {alive _uav}} do {
        private _t = diag_tickTime;
        private _asl = getPosASL _uav;
        private _dir = vectorDir _uav; private _up = vectorUp _uav;
        private _vel = velocity _uav;
        // Sent, as fnc_updateMavlinkBroadcast computes it.
        private _sent = [_uav] call armatak_client_fnc_extractClientPosition;
        private _sHdg = ((getDir _uav) + _gridN + 360) mod 360;
        private _right = _dir vectorCrossProduct _up;
        private _sRoll = (-(_right select 2)) atan2 (_up select 2);
        private _sPitch = asin (((_dir select 2) max -1) min 1);
        private _sNed = [((_vel select 1) * cos _gridN) - ((_vel select 0) * sin _gridN), ((_vel select 0) * cos _gridN) + ((_vel select 1) * sin _gridN), -(_vel select 2)];
        private _sRel = ([(getPosATL _uav) select 2, (getPosASLW _uav) select 2] select (surfaceIsWater _asl)) max 0;
        // Engine references, taken independently.
        private _eHdg = [_asl, _asl vectorAdd (_dir vectorMultiply 100)] call _bearing;
        private _eRelTerrain = (_asl select 2) - (getTerrainHeightASL _asl);
        private _line = format ["t=%1 alt asl=%2 sent=%3 | rel atl=%4 terrain=%5 sent=%6 water=%7 | hdg nose=%8 sent=%9 err=%10 oldRounded=%11",
            (_t - _t0) toFixed 2, (_asl select 2) toFixed 2, (_sent select 3) toFixed 2,
            ((getPosATL _uav) select 2) toFixed 2, _eRelTerrain toFixed 2, _sRel toFixed 2, surfaceIsWater _asl,
            _eHdg toFixed 3, _sHdg toFixed 3, ([_sHdg, _eHdg] call _angle) toFixed 3, ([_sent select 5, _eHdg] call _angle) toFixed 3];
        ["alt", (_sent select 3) - (_asl select 2)] call _add;
        ["hdg", [_sHdg, _eHdg] call _angle] call _add;
        ["hdg_old", [_sent select 5, _eHdg] call _angle] call _add;
        ["roll_old", (asin (((_up select 0) max -1) min 1)) - _sRoll] call _add;
        if (_prev isNotEqualTo []) then {
            _prev params ["_pt", "_pAsl", "_pRoll", "_pPitch", "_pHdg"];
            private _dt = (_t - _pt) max 0.001;
            // Velocity from the displacement, true north through the converter.
            private _d = _asl vectorDiff _pAsl;
            private _h = vectorMagnitude [_d select 0, _d select 1, 0];
            private _brg = if (_h > 0.01) then {[_pAsl, _asl] call _bearing} else {0};
            private _eNed = [_h / _dt * cos _brg, _h / _dt * sin _brg, -(_d select 2) / _dt];
            private _err = _sNed vectorDiff _eNed;
            private _oldNed = [(_sent select 6) * cos (_sent select 5), (_sent select 6) * sin (_sent select 5), 0];
            ["vel", vectorMagnitude _err] call _add;
            ["vel_old", vectorMagnitude (_oldNed vectorDiff _eNed)] call _add;
            ["gs", (vectorMagnitude [_sNed select 0, _sNed select 1, 0]) - _h / _dt] call _add;
            _line = _line + format [" | ned diff=%1 sent=%2 errLen=%3", _eNed apply {_x toFixed 2}, _sNed apply {_x toFixed 2}, (vectorMagnitude _err) toFixed 3];
            _line = _line + format [" | rates deg/s roll=%1 pitch=%2 yaw=%3", ([_sRoll, _pRoll] call _angle) / _dt toFixed 2, (_sPitch - _pPitch) / _dt toFixed 2, ([_sHdg, _pHdg] call _angle) / _dt toFixed 2];
        };
        _line = _line + format [" | roll=%1 pitch=%2 oldRoll=%3 | landed sent=%4 touching=%5 | fuel=%6",
            _sRoll toFixed 2, _sPitch toFixed 2, (asin (((_up select 0) max -1) min 1)) toFixed 2,
            (_sRel <= 1.5) && {(vectorMagnitude [_vel select 0, _vel select 1, 0]) <= 0.5}, isTouchingGround _uav, fuel _uav];
        // Turret camera: sent yaw/pitch against the weapon direction.
        private _sources = missionNamespace getVariable ["armatak_uav_camSources", createHashMap];
        if (count _sources == 0) then {_sources = _uav getVariable ["armatak_uav_camSources", createHashMap]};
        if ("turret" in _sources) then {
            private _b = [_uav, "turret", _sources, ""] call armatak_uav_fnc_cameraMavlink;
            private _weapon = (_sources get "turret") param [5, ""];
            if (_b isNotEqualTo [] && {_weapon isNotEqualTo ""}) then {
                private _wd = _uav weaponDirection _weapon;
                private _sYaw = ((_b select 2) + _gridN + 360) mod 360;
                private _eYaw = [_asl, _asl vectorAdd (_wd vectorMultiply 100)] call _bearing;
                private _ePitch = asin (((_wd select 2) max -1) min 1);
                ["cam_yaw", [_sYaw, _eYaw] call _angle] call _add;
                ["cam_pitch", (_b select 1) - _ePitch] call _add;
                _line = _line + format [" | cam yaw weapon=%1 sent=%2 pitch weapon=%3 sent=%4 hfov=%5 centre=%6",
                    _eYaw toFixed 2, _sYaw toFixed 2, _ePitch toFixed 2, (_b select 1) toFixed 2, (_b select 4) toFixed 2, _b select [6, 4]];
            };
        };
        diag_log ("ARMATAK_TELEM " + _line);
        _prev = [_t, _asl, _sRoll, _sPitch, _sHdg];
        uiSleep 0.5;
    };
    {
        private _s = _y;
        private _msg = format ["ARMATAK_TELEM summary %1: n=%2 mean=%3 max=%4", _x, _s select 0, ((_s select 1) / ((_s select 0) max 1)) toFixed 3, (_s select 2) toFixed 3];
        diag_log _msg; systemChat _msg;
    } forEach _stats;
};
```

Units in the summary:
- metres for `alt`;
- degrees for `hdg`, `roll_old`, `cam_yaw` and `cam_pitch`;
- m/s for `vel` and `gs`.

`hdg_old`, `vel_old` and `roll_old` measure the error of the old encoding on the same samples: the rounded grid heading, the scalar speed along the heading, and `asin(up.x)`. The displacement-based velocity is a 0.5 s average, so the error grows to several m/s in hard manoeuvres.
