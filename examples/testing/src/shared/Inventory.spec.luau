--!strict

local ReplicatedStorage = game:GetService("ReplicatedStorage")

local Inventory = require(ReplicatedStorage.Shared.Inventory)
local JestGlobals = require(ReplicatedStorage.Jest.JestGlobals)

local describe = JestGlobals.describe
local expect = JestGlobals.expect
local it = JestGlobals.it

describe("Inventory.add", function()
	it("stacks the same item", function()
		local inventory = Inventory.new(10)
		Inventory.add(inventory, "wood", 2)
		Inventory.add(inventory, "wood", 3)
		expect(inventory.items).toEqual({ wood = 5 })
	end)

	it("adds only what fits", function()
		local inventory = Inventory.new(4)
		expect(Inventory.add(inventory, "stone", 6)).toBe(4)
		expect(Inventory.add(inventory, "wood", 1)).toBe(0)
	end)
end)
