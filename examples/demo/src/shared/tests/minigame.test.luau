local ReplicatedStorage = game:GetService("ReplicatedStorage")

local JestGlobals = require(ReplicatedStorage.Jest.JestGlobals)
local fishes = require("@shared/fishes")
local minigame = require("@shared/minigame")
local polyfills = require("@shared/utils/polyfills")
local rods = require("@shared/constants/rods")

local describe, expect, it = JestGlobals.describe, JestGlobals.expect, JestGlobals.it

local Random = polyfills.Random

-- Plays 100 frames and returns the state without its tables and userdata, such
-- as the Random object
local function play(seed: number): { [string]: any }
	local random = Random.new(seed)
	local state = minigame.create({
		seed = seed,
		rod = rods.getRod("basic"),
		fish = fishes.getFish("salmon"),
	})
	for _ = 1, 100 do
		minigame.update(state, random:NextInteger(0, 1) == 0)
	end

	local primitives = {}
	for key, value in state :: { [string]: any } do
		if type(value) ~= "table" and type(value) ~= "userdata" then
			primitives[key] = value
		end
	end
	return primitives
end

describe("minigame", function()
	it("should be deterministic given the same seed and inputs", function()
		local seed = 12345
		expect(play(seed)).toEqual(play(seed))
	end)
end)
