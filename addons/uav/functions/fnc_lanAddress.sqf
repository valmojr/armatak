#include "..\script_component.hpp"
/*
 * IPv4 address of this machine as seen from the LAN: the interface that
 * routes to the EUD address from the client dialog. Cached once known.
 *
 * Arguments:
 * None
 *
 * Return Value:
 * Address, or "" when unknown <STRING>
 */

if (GVAR(lanAddress) isNotEqualTo "") exitWith {GVAR(lanAddress)};

private _peer = player getVariable [QEGVAR(client,mavlink_address), ""];
private _reply = ("armatak" callExtension ["uas:lan_ip", [_peer]]) select 0;
if ((_reply select [0, 3]) isEqualTo "OK ") then {
    GVAR(lanAddress) = _reply select [3];
};

GVAR(lanAddress)
