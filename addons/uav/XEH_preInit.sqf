#include "script_component.hpp"

ADDON = false;

PREP_RECOMPILE_START;
#include "XEH_PREP.hpp"
PREP_RECOMPILE_END;

ADDON = true;

// A stream left over from the previous mission stops now, before the new
// one loads (restarting does not close display 46). Nothing is logged when
// none runs or the extension lacks the command.
if (hasInterface) then {
    private _leftover = ("armatak" callExtension ["uas:r2t_stop", []]) select 0;
    if ((_leftover find "OK") isEqualTo 0 && {_leftover isNotEqualTo "OK not_running"}) then {
        "armatak" callExtension ["log", [["info", format ["UAV camera stream left from the previous mission stopped: %1", _leftover]]]];
    };
};
