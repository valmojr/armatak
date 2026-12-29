#include "..\script_component.hpp"
/*
 * Video URL of a UAV, from the existing settings: the UAV's 3DEN video URL
 * first, then the Video Feed URL of the client dialog, then a placeholder.
 *
 * Arguments:
 * 0: UAV, or objNull for the session URL only <OBJECT>
 * 1: For announcing to ATAK <BOOL> (default: true)
 *    true: a loopback host (127.x, localhost, ::1) is replaced by this
 *    machine's LAN address, so the EUD can reach it; if that address is
 *    unknown the placeholder is returned instead of a loopback URL.
 *    false: the URL as configured (used to publish on this machine).
 *
 * Return Value:
 * URL <STRING>
 */

params [["_uav", objNull, [objNull]], ["_forAnnounce", true, [true]]];

private _defaultVideoUri = "rtsp://undefined:554/fpv";

private _normalize = {
	params ["_rawUrl"];

	private _url = trim _rawUrl;
	if (_url isEqualTo "") exitWith {""};

	if (_url find "://" >= 0) exitWith {_url};

	if (_url find "/" >= 0) exitWith {
		format ["rtsp://%1", _url]
	};

	format ["rtp://%1", _url]
};

private _url = "";
if (!isNull _uav) then {
	_url = [[_uav] call armatak_fnc_extract_marker_video_url] call _normalize;
};
if (_url isEqualTo "") then {
	_url = [player getVariable [QEGVAR(client,video_feed_url), ""]] call _normalize;
};
if (_url isEqualTo "") exitWith {_defaultVideoUri};
if (!_forAnnounce) exitWith {_url};

([_url] call FUNC(videoUrlInfo)) params ["", "", "_lanUrl", "_displayUrl"];
if (_lanUrl isEqualTo "") exitWith {
	if (isNil QGVAR(lanWarned)) then {
		GVAR(lanWarned) = true;
		"armatak" callExtension ["log", [["warn", format ["Video URL %1 points at this machine but its LAN address is unknown; announcing %2 instead", _displayUrl, _defaultVideoUri]]]];
	};
	_defaultVideoUri
};

_lanUrl
