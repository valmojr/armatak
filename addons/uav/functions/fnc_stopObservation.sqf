#include "..\script_component.hpp"

if (GVAR(observationPFH) < 0) exitWith {};
[GVAR(observationPFH)] call CBA_fnc_removePerFrameHandler;
GVAR(observationPFH) = -1;
GVAR(observationSource) = [];
GVAR(observationStatus) = "STOPPED";
removeMissionEventHandler ["Ended", GVAR(observationEnded)];
GVAR(observationOperator) removeEventHandler ["Respawn", GVAR(observationRespawn)];
GVAR(observationOperator) = objNull;
"armatak" callExtension ["uas:stop_observation", []];

