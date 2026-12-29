#include "..\script_component.hpp"
/*
 * Splits a video URL and tells whether it points at this machine.
 *
 * Arguments:
 * 0: URL <STRING>
 *
 * Return Value:
 * [isLocal, isRtsp, lanUrl, displayUrl] <ARRAY>
 *   isLocal: host is loopback (127.x, localhost, ::1, 0.0.0.0) or this
 *            machine's LAN address.
 *   isRtsp: scheme is rtsp or rtsps.
 *   lanUrl: the URL with a loopback host replaced by the LAN address, or
 *           "" when the host is loopback and the LAN address is unknown.
 *   displayUrl: lanUrl (or the URL) without user:password, for logs.
 */

params [["_url", "", [""]]];

private _result = [false, false, _url, _url];
private _sep = _url find "://";
if (_sep < 1) exitWith {_result};

private _scheme = toLower (_url select [0, _sep]);
private _rest = _url select [_sep + 3];
private _slash = _rest find "/";
private _authority = if (_slash < 0) then {_rest} else {_rest select [0, _slash]};
private _path = if (_slash < 0) then {""} else {_rest select [_slash]};

private _userinfo = "";
private _hostport = _authority;
private _at = -1;
{
    if (_x isEqualTo 64) then {_at = _forEachIndex};
} forEach (toArray _authority);
if (_at >= 0) then {
    _userinfo = _authority select [0, _at + 1];
    _hostport = _authority select [_at + 1];
};

private _host = _hostport;
private _port = "";
if ((_hostport select [0, 1]) isEqualTo "[") then {
    private _close = _hostport find "]";
    if (_close > 0) then {
        _host = _hostport select [0, _close + 1];
        _port = _hostport select [_close + 1];
    };
} else {
    private _colon = _hostport find ":";
    if (_colon >= 0) then {
        _host = _hostport select [0, _colon];
        _port = _hostport select [_colon];
    };
};

private _hostLower = toLower _host;
private _loopback = (_hostLower in ["localhost", "[::1]", "0.0.0.0"]) || {(_hostLower select [0, 4]) isEqualTo "127."};
private _lan = [] call FUNC(lanAddress);
private _isLocal = _loopback || {_lan isNotEqualTo "" && {_hostLower isEqualTo _lan}};
private _isRtsp = _scheme in ["rtsp", "rtsps"];

private _lanHost = _host;
if (_loopback) then {
    _lanHost = _lan;
};

private _lanUrl = "";
private _displayUrl = format ["%1://%2%3%4", _scheme, _lanHost, _port, _path];
if (_lanHost isNotEqualTo "") then {
    _lanUrl = format ["%1://%2%3%4%5", _scheme, _userinfo, _lanHost, _port, _path];
} else {
    _displayUrl = format ["%1://%2%3%4", _scheme, _host, _port, _path];
};

[_isLocal, _isRtsp, _lanUrl, _displayUrl]
