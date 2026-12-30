#include "script_component.hpp"

ADDON = false;

PREP_RECOMPILE_START;
#include "XEH_PREP.hpp"
PREP_RECOMPILE_END;

ADDON = true;

// An EUD link left over from the previous mission (UDP sockets, mDNS, MAVLink
// endpoint, observation) stops now, before the new one loads. Nothing is
// logged when none runs or the extension lacks the command. TAK TCP stays.
if (hasInterface) then {
    private _leftover = ("armatak" callExtension ["uas:leave_mission", []]) select 0;
    if ((_leftover find "OK released") isEqualTo 0) then {
        "armatak" callExtension ["log", [["info", format ["EUD link left from the previous mission stopped: %1", _leftover]]]];
    };
};
