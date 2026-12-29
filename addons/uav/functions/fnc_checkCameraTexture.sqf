#include "..\script_component.hpp"
/*
 * Tells the player when the camera texture size does not suit the stream.
 * The PiP quality video option sets the render-to-texture size, whatever
 * the texture string asks for (in game: Low 512x512, Ultra 2048x2048 for a
 * 1024x1024 request). The stream is always published at R2T_OUT_W x
 * R2T_OUT_H, so:
 * - a smaller texture is upscaled: the picture has less detail than its size
 *   suggests (status detail=limited_by_source_...);
 * - a larger texture costs game frame rate for detail the stream drops.
 * Each case is told once per mission, again only if it changes.
 *
 * Arguments:
 * 0: uas:r2t_status reply <STRING>
 *
 * Return Value:
 * None
 */

params [["_status", "", [""]]];

private _field = {
    params ["_key"];
    private _token = (_status splitString " ") select {(_x find (_key + "=")) isEqualTo 0};
    if (_token isEqualTo []) exitWith {""};
    (_token select 0) select [count _key + 1]
};

private _src = (["src"] call _field) splitString "x";
if ((count _src) < 2) exitWith {};
private _srcW = parseNumber (_src select 0);
private _srcH = parseNumber (_src select 1);
if (_srcW <= 0 || {_srcH <= 0}) exitWith {};

private _kind = switch (true) do {
    case (_srcW < R2T_OUT_W || {_srcH < R2T_OUT_H}): {"small"};
    case (_srcW > R2T_EDGE || {_srcH > R2T_EDGE}): {"large"};
    default {"ok"};
};
if (_kind isEqualTo GVAR(pipNotice) || {_kind isEqualTo "ok" && {GVAR(pipNotice) isEqualTo ""}}) exitWith {};
GVAR(pipNotice) = _kind;
if (_kind isEqualTo "ok") exitWith {};

private _options = getVideoOptions;
private _pipSize = _options getOrDefault ["pipQuality", -1];
private _pipName = _options getOrDefault ["pipQualityName", ""];
"armatak" callExtension ["log", [["warn", format ["UAV camera texture is %1x%2 for a %3x%4 stream (video option pipQuality=%5 %6, detail=%7)", _srcW, _srcH, R2T_OUT_W, R2T_OUT_H, _pipSize, _pipName, ["detail"] call _field]]]];

private _message = if (_kind isEqualTo "small") then {
    format ["Your PiP quality video setting (%1) renders the UAV camera at %2x%3 pixels. ATAK still receives %4x%5, but upscaled, with less detail. For a sharper picture raise Options, Video, PiP quality.", _pipName, _srcW, _srcH, R2T_OUT_W, R2T_OUT_H]
} else {
    format ["Your PiP quality video setting (%1) renders the UAV camera at %2x%3 pixels, more than the %4x%5 stream uses, at a cost in frame rate. A lower PiP quality that gives %6x%6 is enough.", _pipName, _srcW, _srcH, R2T_OUT_W, R2T_OUT_H, R2T_EDGE]
};
[_message, "warning", "UAS Video"] call EFUNC(main,notify);
