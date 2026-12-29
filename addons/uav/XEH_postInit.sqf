#include "script_component.hpp"

if (!hasInterface) exitWith {};

SETVAR(player,GVAR(mavlinkPFH),-1);
GVAR(observationPFH) = -1;

GVAR(lanAddress) = "";
