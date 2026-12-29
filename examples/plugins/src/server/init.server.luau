--!strict
local DataStore = require("@self/DataStore")

local visits = DataStore.get("Visits"):UpdateAsync("total", function(old: number?)
	return (old or 0) + 1
end)
print(`Visit number {visits}`)
