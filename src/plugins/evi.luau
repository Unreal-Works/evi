--!strict
-- Written by evi. The Studio plugin sets the attribute while evi dev runs.
local url = script:GetAttribute("Url") :: any

return table.freeze({
	-- Where the project's plugins answer, such as "http://localhost:34872".
	-- There is no server outside of evi dev, and never one for players.
	url = if game:GetService("RunService"):IsStudio() then url :: string? else nil,
})
