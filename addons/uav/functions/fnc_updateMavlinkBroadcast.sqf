#include "..\script_component.hpp"

call FUNC(updateCameraStream);

private _broadcastingUav = player getVariable [QGVAR(broadcastingUav), objNull];

if !(player getVariable [QEGVAR(client,eudConnected), false]) exitWith {
	if (!isNull _broadcastingUav) then {
		_broadcastingUav setVariable ["armatak_uav_mavlink_broadcasting", false, true];
		player setVariable [QGVAR(broadcastingUav), objNull];
	};
};

private _uav = getConnectedUAV player;
if (isNull _uav) then {
	_uav = _broadcastingUav;
};

if (isNull _uav || {!alive _uav}) exitWith {
	if (!isNull _broadcastingUav) then {
		_broadcastingUav setVariable ["armatak_uav_mavlink_broadcasting", false, true];
		player setVariable [QGVAR(broadcastingUav), objNull];
		systemChat "UAV broadcasting stopped";
		"armatak" callExtension ["log", [["info", "UAV broadcasting stopped because the UAV is no longer available"]]];
	};
};

if (_broadcastingUav isNotEqualTo _uav) then {
	if (!isNull _broadcastingUav) then {
		_broadcastingUav setVariable ["armatak_uav_mavlink_broadcasting", false, true];
	};
	player setVariable [QGVAR(broadcastingUav), _uav];
	_uav setVariable ["armatak_uav_mavlink_broadcasting", true, true];
	private _callsign = [_uav] call armatak_fnc_extract_marker_callsign;
	systemChat format ["Broadcasting UAV %1", _callsign];
	"armatak" callExtension ["log", [["info", format ["Broadcasting UAV %1 via MAVLink mock to %2", _callsign, player getVariable [QEGVAR(client,mavlink_address), ""]]]]];
};

_uav setVariable ["armatak_uav_mavlink_broadcasting", true, true];

private _mavlinkAddress = player getVariable [QEGVAR(client,mavlink_address), ""];
if (_mavlinkAddress isEqualTo "") exitWith {};

// alt: above sea level (MAVLink alt is MSL); rel_alt: above the ground
// under the UAV. alt - rel_alt is the ground height, used for home.
private _pos = [_uav] call EFUNC(client,extractClientPosition);
// Over the sea ATL is above the seabed: use the height above the water.
private _relAlt = ([(getPosATL _uav) select 2, (getPosASLW _uav) select 2] select (surfaceIsWater (getPosASL _uav))) max 0;
if (isNil {_uav getVariable "armatak_uas_home_atl"}) then {
	_uav setVariable ["armatak_uas_home_atl", getPosATL _uav, true];
	_uav setVariable ["armatak_uas_home_geo", [_pos select 1, _pos select 2, (_pos select 3) - _relAlt], true];
};
private _uuid = [_uav] call armatak_fnc_extract_uuid;
private _callsign = [_uav] call armatak_fnc_extract_marker_callsign;
private _videoUri = [_uav] call FUNC(resolveVideoUri);
// Grid north of the map against true north (the map converters are linear,
// so one angle per map): add it to every angle measured from grid north.
if (isNil QGVAR(gridNorth) || {(GVAR(gridNorth) select 0) isNotEqualTo worldName}) then {
	private _a = [0, 0, 0] call EFUNC(client,convertClientLocation);
	private _b = [0, 1000, 0] call EFUNC(client,convertClientLocation);
	private _dLat = (_b select 0) - (_a select 0);
	private _dLon = ((_b select 1) - (_a select 1)) * cos (_a select 0);
	GVAR(gridNorth) = [worldName, if (_dLat == 0 && {_dLon == 0}) then {0} else {_dLon atan2 _dLat}];
};
private _gridNorth = GVAR(gridNorth) select 1;
private _dir = vectorDir _uav;
private _up = vectorUp _uav;
private _yaw = ((getDir _uav) + _gridNorth + 360) mod 360;
// ZYX angles from the body axes: pitch in -90..90 from the nose, roll in
// -180..180 (right wing down positive), also when inverted.
private _pitch = asin (((_dir select 2) max -1) min 1);
private _right = _dir vectorCrossProduct _up;
private _roll = (-(_right select 2)) atan2 (_up select 2);
// Ground velocity, true north, east, down.
private _vel = velocity _uav;
private _velNed = [
	((_vel select 1) * cos _gridNorth) - ((_vel select 0) * sin _gridNorth),
	((_vel select 0) * cos _gridNorth) + ((_vel select 1) * sin _gridNorth),
	-(_vel select 2)
];
private _uavType = if (_uav isKindOf "Plane") then {1} else {[2, 3] select (_uav isKindOf "Helicopter")};
private _armed = _uav getVariable ["armatak_uas_armed", isEngineOn _uav];
if !(isEngineOn _uav) then {
	_armed = false;
	_uav setVariable ["armatak_uas_armed", false, true];
};
// Horizontal speed over the ground (extractClientPosition gives the scalar
// speed along the body).
private _groundSpeed = vectorMagnitude [_vel select 0, _vel select 1, 0];
private _landed = (_relAlt <= 1.5) && {_groundSpeed <= 0.5};
private _batteryRemaining = round ((((fuel _uav) max 0) min 1) * 100);

private _gimbalRoll = 0;
private _gimbalPitch = _pitch;
private _gimbalYaw = _yaw;
private _hfov = _uav getVariable ["armatak_uas_fov", 60];
private _vfov = _uav getVariable ["armatak_uas_vfov", (_hfov * 0.5625)];
private _imageLat = _pos select 1;
private _imageLon = _pos select 2;
// Without a camera point: the ground under the UAV, above sea level.
private _imageAlt = (_pos select 3) - _relAlt;
private _cameraData = [_uav, "turret"] call armatak_fnc_extract_uas_camera_data;
// The camera sources as the stream renders them; a UAV without a turret
// camera announces only the driver camera.
private _streaming = GVAR(camActive) && {GVAR(camUav) isEqualTo _uav};
private _sources = if (_streaming) then {GVAR(camSources)} else {
	if (isNil {_uav getVariable QGVAR(camSources)}) then {
		_uav setVariable [QGVAR(camSources), [_uav] call FUNC(cameraSources)];
	};
	_uav getVariable [QGVAR(camSources), createHashMap]
};
private _hasTurretCamera = "turret" in _sources;

if (_cameraData isEqualType [] && {(count _cameraData) >= 6}) then {
	_gimbalYaw = ((_cameraData param [0, getDir _uav]) + _gridNorth + 360) mod 360;
	_gimbalPitch = _cameraData param [1, _pitch];
	_hfov = _cameraData param [2, _hfov];
	_vfov = _uav getVariable ["armatak_uas_vfov", (_hfov * 0.5625)];

	private _spiGeo = _cameraData param [5, []];
	if (_spiGeo isEqualType [] && {(count _spiGeo) >= 3}) then {
		_imageLat = _spiGeo select 0;
		_imageLon = _spiGeo select 1;
		_imageAlt = _spiGeo select 2;
	};
};

private _systemPayload = [
	_mavlinkAddress,
	_uuid,
	_callsign,
	_uavType,
	_pos select 1,
	_pos select 2,
	_pos select 3,
	_relAlt,
	_yaw,
	_groundSpeed,
	_roll,
	_pitch,
	_yaw,
	parseNumber _armed,
	parseNumber _landed,
	_gimbalRoll,
	_gimbalPitch,
	_gimbalYaw,
	_videoUri,
	_hfov,
	_vfov,
	_imageLat,
	_imageLon,
	_imageAlt,
	parseNumber _hasTurretCamera,
	_batteryRemaining
];

// After the 26 fields: the picture format and one block per camera
// (fnc_cameraMavlink), so each MAVLink camera component reports its own
// camera. A camera's own path is announced once its session delivers;
// until then (and when this UAV is not published here) its URI is "",
// which falls back to the UAV's video URL above.
private _cameraUri = {
	params ["_source"];
	if (!_streaming || {!GVAR(camMirror)}) exitWith {""};
	private _view = GVAR(camViews) getOrDefault [_source, createHashMap];
	if ((GVAR(camStates) getOrDefault [_view getOrDefault ["key", ""], ""]) isNotEqualTo "running") exitWith {""};
	([_view get "url"] call FUNC(videoUrlInfo)) select 2
};
_systemPayload pushBack ([[0, 0, 0], [R2T_OUT_W, R2T_OUT_H, R2T_FPS]] select _streaming);
{
	private _block = [_uav, _x, _sources, [_x] call _cameraUri] call FUNC(cameraMavlink);
	if (_block isNotEqualTo []) then {
		_block set [2, ((_block select 2) + _gridNorth + 360) mod 360];
	};
	_systemPayload pushBack _block;
} forEach ["driver", "turret"];
// Ground velocity [north, east, down], m/s, true north.
_systemPayload pushBack _velNed;

"armatak" callExtension ["uas:send_uas_system", [_systemPayload]];
