#include "..\script_component.hpp"

params [["_bind", "", [""]], ["_peer", "", [""]]];
if (!hasInterface || {GVAR(observationPFH) >= 0}) exitWith {false};

private _result = "armatak" callExtension ["uas:start_observation", [_bind, _peer]];
if (_result isNotEqualTo ["OK", 0, 0]) exitWith {
    [format ["MAVLink observation setup failed (%1)", _result select 0], "error", "UAS"] call EFUNC(main,notify);
    false
};

GVAR(observationEpoch) = diag_tickTime;
GVAR(observationGeneration) = 0;
GVAR(observationSource) = [];
GVAR(observationStatus) = "WAITING_FOR_SOURCE";
GVAR(observationEnded) = addMissionEventHandler ["Ended", {call FUNC(stopObservation)}];
GVAR(observationRespawn) = player addEventHandler ["Respawn", {call FUNC(stopObservation)}];
GVAR(observationOperator) = player;
GVAR(observationPFH) = [{
    if (GVAR(observationSource) isEqualTo []) exitWith {};
    GVAR(observationSource) params ["_uav", "_uuid", "_sysid", "_kind", "_camera", "_home", "_mslOffset"];
    if (isNull _uav || {!alive _uav}) exitWith {
        GVAR(observationSource) = [];
        GVAR(observationStatus) = "SOURCE_LOST";
        ["UAS observation source lost", "warning", "UAS"] call EFUNC(main,notify);
    };

    private _position = [];
    if (toLower worldName isEqualTo "altis") then {
        private _asl = getPosASL _uav;
        private _geo = _asl call armatak_fnc_convert_to_altis;
        private _velocity = velocity _uav;
        private _msl = (_asl select 2) + _mslOffset;
        _position = [_geo select 0, _geo select 1, _msl, _msl - (_home select 2), _velocity select 1, _velocity select 0, -(_velocity select 2)];
    };

    private _direction = vectorDir _uav;
    private _up = vectorUp _uav;
    private _right = _direction vectorCrossProduct _up;
    private _horizontal = vectorMagnitude [_direction select 0, _direction select 1, 0];
    private _attitude = [
        (-(_right select 2)) atan2 (_up select 2),
        (_direction select 2) atan2 _horizontal,
        (_direction select 0) atan2 (_direction select 1)
    ];
    private _sample = [1, _uuid, GVAR(observationGeneration), round ((diag_tickTime - GVAR(observationEpoch)) * 1000), _sysid, _kind, _camera, _position, _attitude, _home];
    private _result = "armatak" callExtension ["uas:send_observation", [_sample]];
    private _status = if ((_result select 1) isEqualTo 0 && {(_result select 2) isEqualTo 0}) then {_result select 0} else {"INVALID_SAMPLE"};
    if (_status isNotEqualTo GVAR(observationStatus)) then {
        GVAR(observationStatus) = _status;
        if (_status isEqualTo "OK") then {
            ["MAVLink observation transmitting", "success", "UAS"] call EFUNC(main,notify);
        } else {
            [format ["MAVLink observation fault (%1)", _status], "warning", "UAS"] call EFUNC(main,notify);
        };
    };
}, 0.5, []] call CBA_fnc_addPerFrameHandler;
true

