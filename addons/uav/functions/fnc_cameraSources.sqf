#include "..\script_component.hpp"
/*
 * The camera sources of a UAV, read from its config the way the engine
 * defines its own views. Nothing here is specific to a UAV model.
 *
 * "turret": the gunner optics view of the camera turret.
 *   position  memoryPointGunnerOptics of the turret (else uavCameraGunnerPos)
 *   direction the turret weapon's weaponDirection (else the
 *             uavCameraGunnerPos -> uavCameraGunnerDir memory pair)
 *   zoom      initFov of the first OpticsIn class (else of the turret)
 * "driver": the driver (pilot camera) view.
 *   position  memoryPointDriverOptics (else uavCameraDriverPos)
 *   direction the body's forward axis turned by initAngleX/initAngleY of the
 *             view class, fixed to the body. The uavCameraDriverPos ->
 *             uavCameraDriverDir pair is the terminal's small picture and
 *             differs (15 deg on the AR-2 Darter); it is not used.
 *   zoom      initFov of ViewOptics with a driver optics model, else ViewPilot
 *
 * Arguments:
 * 0: UAV <OBJECT>
 *
 * Return Value:
 * Source name -> [role, posPoint, [pairPos, pairDir], initFov, turretPath, weapon, modelDir] <HASHMAP>
 *   modelDir: fixed model-space view direction ([] for the turret, which
 *   moves).
 *   role is the UAVControl seat of that view: "GUNNER" or "DRIVER".
 */

params [["_uav", objNull, [objNull]]];

private _config = configOf _uav;
private _sources = createHashMap;

private _turrets = allTurrets [_uav, false];
private _turret = [];
if ([0] in _turrets) then {
    _turret = [0];
} else {
    private _index = _turrets findIf {(getText (([_uav, _x] call BIS_fnc_turretConfig) >> "memoryPointGunnerOptics")) isNotEqualTo ""};
    if (_index >= 0) then {_turret = _turrets select _index};
};
if (_turret isNotEqualTo []) then {
    private _turretConfig = [_uav, _turret] call BIS_fnc_turretConfig;
    private _posPoint = getText (_turretConfig >> "memoryPointGunnerOptics");
    if (_posPoint isEqualTo "") then {_posPoint = getText (_config >> "uavCameraGunnerPos")};
    private _optics = configProperties [_turretConfig >> "OpticsIn", "isClass _x", true];
    private _initFov = if (_optics isNotEqualTo []) then {
        getNumber ((_optics select 0) >> "initFov")
    } else {
        getNumber (_turretConfig >> "initFov")
    };
    if (_initFov <= 0) then {_initFov = R2T_DEFAULT_FOV};
    private _weapon = (_uav weaponsTurret _turret) param [0, ""];
    _sources set ["turret", [
        "GUNNER",
        _posPoint,
        [getText (_config >> "uavCameraGunnerPos"), getText (_config >> "uavCameraGunnerDir")],
        _initFov,
        _turret,
        _weapon,
        []
    ]];
};

private _driverPos = getText (_config >> "memoryPointDriverOptics");
if (_driverPos isEqualTo "") then {_driverPos = getText (_config >> "uavCameraDriverPos")};
private _driverView = ["ViewPilot", "ViewOptics"] select ((getText (_config >> "driverOpticsModel")) isNotEqualTo "");
private _driverFov = getNumber (_config >> _driverView >> "initFov");
// initAngleX: degrees down from the body axis; initAngleY: degrees left.
private _pitch = -(getNumber (_config >> _driverView >> "initAngleX"));
private _yaw = getNumber (_config >> _driverView >> "initAngleY");
private _driverDir = [-(sin _yaw) * (cos _pitch), (cos _yaw) * (cos _pitch), sin _pitch];
if (_driverFov <= 0) then {_driverFov = R2T_DEFAULT_FOV};
_sources set ["driver", [
    "DRIVER",
    _driverPos,
    [getText (_config >> "uavCameraDriverPos"), getText (_config >> "uavCameraDriverDir")],
    _driverFov,
    [],
    "",
    _driverDir
]];

_sources
