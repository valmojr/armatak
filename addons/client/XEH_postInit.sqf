#include "script_component.hpp"

if (!hasInterface) exitWith {};

_local_address = "armatak" callExtension ["local_ip", []] select 0;

SETVAR(player,GVAR(localAddress),_local_address);
SETVAR(player,GVAR(eudConnected),false);
SETVAR(player,GVAR(lrfEnabled),false);

call FUNC(initCuratorRouterIndicators);

// Leaving the mission from the menu, the editor or a disconnect closes the
// mission display: the EUD link stops at once. Pause, map, death, respawn and
// minimizing do not close it. The handler calls only the extension, as the
// mission's functions may already be gone, and nothing about it is stored.
[{!isNull findDisplay 46}, {
    (findDisplay 46) displayAddEventHandler ["Unload", {
        private _reply = ("armatak" callExtension ["uas:leave_mission", []]) select 0;
        if ((_reply find "OK released") isEqualTo 0) then {
            "armatak" callExtension ["log", [["info", format ["EUD link stopped (Mission closed): %1", _reply]]]];
        };
    }];
}] call CBA_fnc_waitUntilAndExecute;
