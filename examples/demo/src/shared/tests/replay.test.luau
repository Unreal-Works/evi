local ReplicatedStorage = game:GetService("ReplicatedStorage")

local JestGlobals = require(ReplicatedStorage.Jest.JestGlobals)
local fishes = require("@shared/fishes")
local minigame = require("@shared/minigame")
local replay = require("@shared/replay")
local rods = require("@shared/constants/rods")

local describe, expect, it = JestGlobals.describe, JestGlobals.expect, JestGlobals.it

describe("replay", function()
	it("should encode and decode replay", function()
		local frames = 120
		local inputs = table.create(frames // 10, 10)

		local data = replay.encodeReplay(frames, inputs)
		local decodedFrames, decodedInputs = replay.decodeReplay(data)

		expect(decodedFrames).toBe(frames)
		expect(decodedInputs).toEqual(inputs)
	end)

	it("should record inputs", function()
		local state = minigame.create({
			seed = 0,
			rod = rods.getRod("basic"),
			fish = fishes.getFish("salmon"),
		})
		local recorder = replay.createRecorder(state)
		local totalFrames = 100

		for frame = 1, totalFrames do
			local input = (frame % 15) < 7
			minigame.update(state, input)
			recorder.record(input)
		end

		-- The frames where the input changed
		expect(recorder.inputs).toEqual({ 1, 7, 15, 22, 30, 37, 45, 52, 60, 67, 75, 82, 90, 97 })

		local data = replay.encodeReplay(totalFrames, recorder.inputs)
		local decodedFrames, decodedInputs = replay.decodeReplay(data)

		expect(decodedFrames).toBe(totalFrames)
		expect(decodedInputs).toEqual(recorder.inputs)
	end)
end)
