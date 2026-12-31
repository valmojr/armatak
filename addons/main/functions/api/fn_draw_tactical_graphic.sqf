// function name: armatak_fnc_draw_tactical_graphic
// function author: Valmo, ArmaTAK contributors
// function description: Sends a MIL-STD-2525C tactical graphic to the TAK Server in the CoT
//   form ATAK draws (2525C symbol + text modifiers).
//
// Arguments:
// 0: Positions or objects <ARRAY>
//      1 position              -> single-point graphic (decision point, contact point, ...)
//      1 position + radius     -> circular area (RFA, NFA, ...)
//      axes / counterattack / direction of attack: rear first, tip last
//      block: bar end, bar end, stem end | delay: tip, end of line, arc point
//      retain: centre, radius point | screen/guard/cover: vertex, tip, tip
//      areas are closed automatically
// 1: 2525C SIDC, 15 characters <STRING> (e.g. "GFGPOLAGM-----X")
// 2: Callsign/title <STRING> (default: "" = the T modifier)
// 3: Closed polygon <BOOL> (default: false; known 2525C areas close anyway)
// 4: Stale time in seconds <NUMBER> (default: 86400)
// 5: Stroke colour as signed ARGB int <NUMBER> (default: 0 = 2525C colour:
//      friendly control measures black, friendly tasks/axes blue, hostile red, obstacles green)
// 6: Fill colour as signed ARGB int <NUMBER> (default: 0 = no fill)
// 7: Stroke weight <NUMBER> (default: 3)
// 8: Text modifiers <ARRAY> of [code, text] (default: []), e.g. [["T", "OBJ GOLD"], ["W", "061200Z"]]
//      Codes: T, T1, H, H1, H2, N, W, W1, B, C, AM, AN, X, X1, Q, V, Y
// 9: Axis arrowhead width in metres <NUMBER> (default: 0 = a fifth of the axis length)
// 10: Circle radius in metres <NUMBER> (default: 0)
// 11: Line style "solid", "dashed" or "" <STRING> (default: "" = dashed when the SIDC status is A)
// 12: Scope for armatak_fnc_delete_registered_cots <STRING> (default: "")
//
// Returns: the graphic's UID, or "" if nothing was sent <STRING>
//
// Examples:
// [[getMarkerPos "rear", getMarkerPos "obj"], "GFGPOLAGM-----X", "", false, 86400, 0, 0, 3, [["T", "1 BG"]]] call armatak_fnc_draw_tactical_graphic;
// [[getMarkerPos "church"], "GFFPACRC-------", "RFA CHURCH", false, 86400, 0, 0, 3, [["T", "CHURCH"]], 0, 150] call armatak_fnc_draw_tactical_graphic;
// [[getMarkerPos "dp1"], "GFGPPD---------", "", false, 86400, 0, 0, 3, [["T", "1"]]] call armatak_fnc_draw_tactical_graphic;
//
// Public: Yes

params [
	["_points", [], [[]]],
	["_milsym", "", [""]],
	["_callsign", "", [""]],
	["_closed", false, [true]],
	["_staleSeconds", 86400, [0]],
	["_strokeColor", 0, [0]],
	["_fillColor", 0, [0]],
	["_strokeWeight", 3, [0]],
	["_modifiers", [], [[]]],
	["_widthMeters", 0, [0]],
	["_radiusMeters", 0, [0]],
	["_strokeStyle", "", [""]],
	["_scope", "", [""]]
];

if ((count _milsym) != 15) exitWith {""};
if ((count _points) < 1) exitWith {""};

private _pointStrings = [];
private _center = [];

{
	private _position = if (_x isEqualType objNull) then {
		getPos _x
	} else {
		_x
	};

	if ((count _position) >= 2) then {
		private _altitude = _position param [2, 0, [0]];
		private _realLocation = [_position select 0, _position select 1, _altitude] call armatak_client_fnc_convertClientLocation;
		_pointStrings pushBack format ["%1 %2 %3", (_realLocation select 0) toFixed 6, (_realLocation select 1) toFixed 6, (_realLocation select 2) toFixed 1];

		if (_center isEqualTo []) then {
			_center = _realLocation;
		};
	};
} forEach _points;

if (_pointStrings isEqualTo []) exitWith {""};

// An explicit closed polygon repeats its first point (2525C areas close themselves).
if (_closed && {(count _pointStrings) >= 3} && {(_pointStrings select 0) != (_pointStrings select -1)}) then {
	_pointStrings pushBack (_pointStrings select 0);
};

// "CODE=text|CODE=text". Text may not contain the separators or commas
// (arma-rs splits quoted strings on commas).
private _modifierText = ((_modifiers select {_x isEqualType [] && {(count _x) >= 2}}) apply {
	private _text = str (_x select 1);
	if ((_x select 1) isEqualType "") then {_text = _x select 1};
	_text = (_text splitString "|=,") joinString " ";
	format ["%1=%2", _x select 0, _text]
}) joinString "|";

private _type = switch (true) do {
	case ((count _pointStrings) == 1 && {_radiusMeters > 0}): {"u-d-c-c"};
	case ((count _pointStrings) == 1): {"a-u-G"};
	default {"u-d-f"};
};

private _uuid = "armatak" callExtension ["uuid", []] select 0;
private _payload = [
	_uuid,
	_milsym,
	_pointStrings joinString ";",
	_modifierText,
	(_callsign splitString ",") joinString " ",
	_staleSeconds max 1,
	_strokeColor,
	_fillColor,
	_strokeWeight max 1,
	_strokeStyle,
	_widthMeters max 0,
	_radiusMeters max 0
];

"armatak" callExtension ["tcp_socket:draw:tactical", [_payload]];

[_scope, _uuid, _type, _center select 0, _center select 1, _center select 2] call armatak_fnc_register_cot;

_uuid
