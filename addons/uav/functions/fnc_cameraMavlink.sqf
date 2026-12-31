#include "..\script_component.hpp"
/*
 * What the MAVLink camera component of one camera source reports: its
 * attitude, field of view and the ground point at the picture centre, from
 * the same pose the stream renders (fnc_cameraPose), so each component
 * describes its own camera and never the other one.
 *
 * Arguments:
 * 0: UAV <OBJECT>
 * 1: Source, "driver" or "turret" <STRING>
 * 2: Camera sources of the UAV (fnc_cameraSources) <HASHMAP>
 * 3: URI announced for this camera, "" for the UAV's video URL <STRING>
 *
 * Return Value:
 * [uri, pitch, yaw, roll, hfov, vfov, hasCentre, lat, lon, altMsl] <ARRAY>
 *   degrees; yaw absolute, 0 north, clockwise; pitch up positive; roll
 *   positive when the picture's top leans right. [] when the UAV has no
 *   such source.
 */

params [["_uav", objNull, [objNull]], ["_source", "", [""]], ["_sources", createHashMap, [createHashMap]], ["_uri", "", [""]]];

if (isNull _uav || {!(_source in _sources)}) exitWith {[]};

([_uav, _source, _sources] call FUNC(cameraPose)) params ["_point", "_offset", "_dir", "_up", "_fov"];

private _sensor = if (_point isEqualTo "") then {
    _uav modelToWorldVisualWorld _offset
} else {
    _uav modelToWorldVisualWorld ((_uav selectionPosition [_point, "Memory"]) vectorAdd _offset)
};
private _wDir = vectorNormalized (_uav vectorModelToWorldVisual _dir);
private _wUp = vectorNormalized (_uav vectorModelToWorldVisual _up);

private _pitch = asin (((_wDir select 2) max -1) min 1);
private _yaw = (((_wDir select 0) atan2 (_wDir select 1)) + 360) mod 360;
// Roll of the picture about its axis, against the level picture.
private _levelRight = _wDir vectorCrossProduct [0, 0, 1];
private _roll = 0;
if ((vectorMagnitude _levelRight) <= 0.01) then {
    // Looking (almost) straight down or up: the axis gives no yaw; the
    // picture top does, and the roll is then part of it.
    _yaw = (((_wUp select 0) atan2 (_wUp select 1)) + 360) mod 360;
} else {
    _levelRight = vectorNormalized _levelRight;
    private _levelUp = _levelRight vectorCrossProduct _wDir;
    _roll = (_wUp vectorDotProduct _levelRight) atan2 (_wUp vectorDotProduct _levelUp);
};
// _fov is tan(vfov / 2); the picture is R2T_OUT_W x R2T_OUT_H.
private _vfov = 2 * atan _fov;
private _hfov = 2 * atan (_fov * R2T_OUT_W / R2T_OUT_H);

private _end = _sensor vectorAdd (_wDir vectorMultiply R2T_GROUND_RAY);
private _hit = terrainIntersectAtASL [_sensor, _end];
if ((_wDir select 2) < -0.0001 && {(_sensor select 2) > 0} && {_hit isEqualTo [0, 0, 0] || {(_hit select 2) < 0}}) then {
    private _t = (_sensor select 2) / -(_wDir select 2);
    if (_t <= R2T_GROUND_RAY) then {_hit = _sensor vectorAdd (_wDir vectorMultiply _t)};
};
private _centre = [0, 0, 0, 0];
if (_hit isNotEqualTo [0, 0, 0]) then {
    ([_hit select 0, _hit select 1, _hit select 2] call armatak_client_fnc_convertClientLocation) params [["_lat", 0], ["_lon", 0]];
    _centre = [1, _lat, _lon, _hit select 2];
};

[_uri, _pitch, _yaw, _roll, _hfov, _vfov] + _centre
