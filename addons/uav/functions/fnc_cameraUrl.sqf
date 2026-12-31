#include "..\script_component.hpp"
/*
 * URL of one camera of a UAV, from the UAV's video URL: the last path
 * segment gets a suffix, before any query string.
 *   rtsp://127.0.0.1:8554/uas1        + "driver" -> rtsp://127.0.0.1:8554/uas1_driver
 *   rtsp://127.0.0.1:8554/live/uas1?x + "turret" -> rtsp://127.0.0.1:8554/live/uas1_turret?x
 *   rtsp://127.0.0.1:8554             + "driver" -> rtsp://127.0.0.1:8554/driver
 *
 * Arguments:
 * 0: Video URL <STRING>
 * 1: Suffix, "driver" or "turret" <STRING>
 *
 * Return Value:
 * URL <STRING>
 */

params [["_url", "", [""]], ["_suffix", "", [""]]];

if (_url isEqualTo "" || {_suffix isEqualTo ""}) exitWith {_url};
private _sep = _url find "://";
if (_sep < 1) exitWith {_url};

private _query = _url find "?";
private _head = _url;
private _tail = "";
if (_query >= 0) then {
    _head = _url select [0, _query];
    _tail = _url select [_query];
};
if ((_head select [count _head - 1]) isEqualTo "/") then {
    _head = _head select [0, count _head - 1];
};
// No path after the authority: the suffix is the whole path.
if (((_head select [_sep + 3]) find "/") < 0) exitWith {format ["%1/%2%3", _head, _suffix, _tail]};
format ["%1_%2%3", _head, _suffix, _tail]
