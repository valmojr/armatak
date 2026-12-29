#include "..\script_component.hpp"
/*
 * Video URL of a UAV, from the existing settings: the UAV's 3DEN video URL
 * first, then the Video Feed URL of the client dialog, then a placeholder.
 *
 * Arguments:
 * 0: UAV, or objNull for the session URL only <OBJECT>
 *
 * Return Value:
 * URL <STRING>
 */

params [["_uav", objNull, [objNull]]];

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

_url
