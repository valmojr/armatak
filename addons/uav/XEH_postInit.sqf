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
