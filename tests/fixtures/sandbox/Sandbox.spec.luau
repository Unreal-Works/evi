-- What modules may count on in Jest's sandbox, whichever way evi runs them.
local JestGlobals = require("@JestGlobals")
local expect = JestGlobals.expect
local it = JestGlobals.it
local jest = JestGlobals.jest

local Shared = script.Parent

JestGlobals.beforeEach(function()
	jest.resetModules()
end)

JestGlobals.afterEach(function()
	jest.useRealTimers()
	jest.restoreAllMocks()
end)

it("loads modules again after a reset", function()
	local before = require(Shared.Counter)
	expect(before.add()).toBe(1)
	expect(require(Shared.Counter)).toBe(before)
	jest.resetModules()
	expect(require(Shared.Counter)).never.toBe(before)
	expect(require(Shared.Counter).count).toBe(0)
end)

it("isolates modules", function()
	local outer, inner = require(Shared.Counter), nil
	jest.isolateModules(function()
		inner = require(Shared.Counter)
	end)
	expect(inner).never.toBe(outer)
end)

it("mocks modules by instance and by path", function()
	jest.mock(Shared.Dice, function()
		return {
			roll = function()
				return 40
			end,
		}
	end)
	jest.mock("./Counter", function()
		return { count = 2 }
	end)
	expect(require(Shared.User).roll()).toBe(42)
	expect(jest.requireActual("./Counter").count).toBe(0)
	jest.unmock("./Counter")
	jest.unmock(Shared.Dice)
end)

it("fakes timers", function()
	local Clock = require(Shared.Clock)
	jest.useFakeTimers()
	jest.setSystemTime(1000)
	local called = false
	Clock.later(function()
		called = true
	end)
	expect(called).toBe(false)
	jest.advanceTimersByTime(5000)
	expect(called).toBe(true)
	expect({ Clock.now() }).toEqual({ 1005, 1005 })
end)

it("mocks globals", function()
	local Dice = require(Shared.Dice)
	jest.spyOn(jest.globalEnv.math, "random").mockReturnValue(9)
	expect({ Dice.roll(), Dice.rollAgain() }).toEqual({ 9, 9 })
	local print = jest.spyOn(jest.globalEnv, "print")
	print.mockImplementation(function() end)
	expect(Dice.say("quiet")).toBe(1)
	expect(print).toHaveBeenCalledWith("quiet")
end)

it("keeps the globals of a module apart", function()
	expect(require(Shared.Globals).loads()).toBe(1)
	jest.resetModules()
	expect(require(Shared.Globals).loads()).toBe(1)
end)

it("shows modules an environment with their script", function()
	local Environment = require(Shared.Environment)
	expect(Environment.script).toBe(Shared.Environment)
	expect(Environment.caller()).toBe(script)
end)

it("runs unusual modules", function()
	expect(require(Shared.Varargs)).toEqual({ count = 0 })
	expect(require(Shared.Many)).toEqual({ last = 199, script = Shared.Many, floor = 1 })
end)

it("leaves the code and its lines as they are", function()
	local ok, err = pcall(require(Shared.Fail).fail)
	expect(ok).toBe(false)
	expect(err).toContain("Fail:7: on line 7")
	expect(string.sub(Shared.Counter.Source, 1, 25)).toBe("--!strict\nlocal Counter =")
end)

it("keeps built-in functions fast", function()
	-- Three times in a row, in case something else is busy.
	for _ = 1, 3 do
		if require(Shared.Fast)() < require(Shared.Slow)() * 0.6 then
			return
		end
	end
	error("a module without an environment of its own should be a lot faster")
end)
