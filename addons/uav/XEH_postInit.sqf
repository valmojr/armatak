#include "script_component.hpp"

if (!hasInterface) exitWith {};

SETVAR(player,GVAR(mavlinkPFH),-1);
GVAR(observationPFH) = -1;

GVAR(lanAddress) = "";
GVAR(camActive) = false;
GVAR(camUav) = objNull;
GVAR(camUrl) = "";
GVAR(camCtrls) = [];
GVAR(camViews) = createHashMap;
GVAR(camMirror) = false;
GVAR(camStates) = createHashMap;
GVAR(camSources) = createHashMap;
GVAR(camSource) = "";
GVAR(camFovs) = createHashMap;
GVAR(camAttach) = [];
GVAR(camPosCheck) = [];
GVAR(camDriverCheck) = -1;
GVAR(camCheckAt) = createHashMap;
GVAR(camDirCheck) = [];
GVAR(pipNotice) = "";
GVAR(camKlv) = false;
GVAR(camKlvError) = "";
GVAR(camState) = "";
GVAR(camStatusAt) = 0;
GVAR(camLogAt) = 0;
GVAR(camRetry) = 0;
GVAR(camLastError) = "";
GVAR(camUnit) = objNull;
GVAR(camFrameEH) = -1;
GVAR(camEndedEH) = -1;
GVAR(camMPEndedEH) = -1;
GVAR(camKilledEH) = -1;
GVAR(camRespawnEH) = -1;
GVAR(camDisplay) = displayNull;
GVAR(camUnloadEH) = -1;

// A stream left over from the previous mission stops now. Nothing is logged
// when none runs or the extension lacks the command.
private _leftover = ("armatak" callExtension ["uas:r2t_stop", []]) select 0;
if ((_leftover find "OK") isEqualTo 0 && {_leftover isNotEqualTo "OK not_running"}) then {
    "armatak" callExtension ["log", [["info", format ["UAV camera stream left from the previous mission stopped: %1", _leftover]]]];
};
