local ReplicatedStorage = game:GetService("ReplicatedStorage")

local JestGlobals = require(ReplicatedStorage.Jest.JestGlobals)
local stats = require("@shared/stats")

local describe, expect, it = JestGlobals.describe, JestGlobals.expect, JestGlobals.it

describe("stats", function()
	it("progress speed should be reversible", function()
		for percentage = -1, 1, 0.1 do
			local speed = stats.getProgressSpeed(percentage)
			expect(stats.getProgressSpeedPercentage(speed)).toBeCloseTo(percentage, 4)
		end
	end)
end)
