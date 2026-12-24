--!strict
--!native

-- The line number has to be right.
local warned = warn ~= nil
local function fail(): never
	error(if warned then "on line 7" else "")
end

return { fail = fail }
