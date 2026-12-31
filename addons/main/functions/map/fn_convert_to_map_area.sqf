/*
 * Convert a world position using the current world's CfgWorlds mapArea bounds.
 * Used as a fallback for maps without a dedicated ARMATAK converter.
 *
 * Argument:
 * 0: World X position (west to east) <NUMBER>
 * 1: World Y position (south to north) <NUMBER>
 * 2: Altitude <NUMBER>
 *
 * Return Value:
 * ARRAY -> [latitude, longitude, altitude], or [] if mapArea is unavailable/invalid.
 *
 * Public: No
 */

params [
	["_worldX", 0, [0]],
	["_worldY", 0, [0]],
	["_altitude", 0, [0]]
];

private _worldConfig = configFile >> "CfgWorlds" >> worldName;
private _mapArea = getArray (_worldConfig >> "mapArea");
private _mapSize = worldSize;

if (count _mapArea != 4 || {_mapSize <= 0}) exitWith {[]};

// CfgWorlds documents mapArea as {west, south, east, north}. Some terrain
// configs store the same corners as {south, west, north, east}; identify that
// layout using the world's configured longitude/latitude when available.
private _areaLonLatValid =
	((_mapArea select 0) >= -180) && {(_mapArea select 0) <= 180} &&
	{(_mapArea select 2) >= -180} && {(_mapArea select 2) <= 180} &&
	{(_mapArea select 1) >= -90} && {(_mapArea select 1) <= 90} &&
	{(_mapArea select 3) >= -90} && {(_mapArea select 3) <= 90};
private _areaLatLonValid =
	((_mapArea select 0) >= -90) && {(_mapArea select 0) <= 90} &&
	{(_mapArea select 2) >= -90} && {(_mapArea select 2) <= 90} &&
	{(_mapArea select 1) >= -180} && {(_mapArea select 1) <= 180} &&
	{(_mapArea select 3) >= -180} && {(_mapArea select 3) <= 180};

if (!_areaLonLatValid && {!_areaLatLonValid}) exitWith {[]};

private _useLatLonOrder = !_areaLonLatValid;
if (_areaLonLatValid && {_areaLatLonValid} && {isNumber (_worldConfig >> "longitude")} && {isNumber (_worldConfig >> "latitude")}) then {
	private _worldLongitude = getNumber (_worldConfig >> "longitude");
	private _worldLatitude = abs (getNumber (_worldConfig >> "latitude"));
	private _lonLatError =
		abs (((_mapArea select 0) + (_mapArea select 2)) / 2 - _worldLongitude) +
		abs (abs (((_mapArea select 1) + (_mapArea select 3)) / 2) - _worldLatitude);
	private _latLonError =
		abs (((_mapArea select 1) + (_mapArea select 3)) / 2 - _worldLongitude) +
		abs (abs (((_mapArea select 0) + (_mapArea select 2)) / 2) - _worldLatitude);
	_useLatLonOrder = _latLonError < _lonLatError;
};

private _west = _mapArea select 0;
private _south = _mapArea select 1;
private _east = _mapArea select 2;
private _north = _mapArea select 3;

if (_useLatLonOrder) then {
	_west = _mapArea select 1;
	_south = _mapArea select 0;
	_east = _mapArea select 3;
	_north = _mapArea select 2;
};

if (_west >= _east || {_south >= _north}) exitWith {[]};

private _xFactor = _worldX / _mapSize;
private _yFactor = _worldY / _mapSize;
private _latitude = _south + (_yFactor * (_north - _south));
private _longitude = _west + (_xFactor * (_east - _west));

[_latitude, _longitude, _altitude]
