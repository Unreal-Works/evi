--!strict
-- Tests get their globals from here: `require(ReplicatedStorage.Jest.JestGlobals)`.
--
-- Jest's runtime recognizes the module by its name and never runs this body in a
-- test. The types are for editors and `evi analyze`, which evi points at this
-- file. They restate those of Jest Roblox's own packages in one place.

type TestBody = (...any) -> ...any
type Block = () -> ()

-- Functions with fields. Each spells out its metatable, because the old type
-- solver can't read one that is built from type parameters.
type DefineTest = { __call: (self: any, name: string, body: TestBody, timeout: number?) -> () }
type EachTest = (...any) -> (name: string, body: TestBody, timeout: number?) -> ()
type Test = typeof(setmetatable({} :: { each: EachTest }, {} :: DefineTest))
export type It = typeof(setmetatable(
	{} :: { each: EachTest, only: Test, skip: Test, todo: (name: string) -> () },
	{} :: DefineTest
))

type DefineBlock = { __call: (self: any, name: string, block: Block) -> () }
type EachBlock = (...any) -> (name: string, block: (...any) -> ()) -> ()
type Describable = typeof(setmetatable({} :: { each: EachBlock }, {} :: DefineBlock))
export type Describe = typeof(setmetatable(
	{} :: { each: EachBlock, only: Describable, skip: Describable },
	{} :: DefineBlock
))

export type Matchers = {
	never: Matchers,
	resolves: any,
	rejects: any,
	lastCalledWith: (...any) -> (),
	lastReturnedWith: (any) -> (),
	nthCalledWith: (number, ...any) -> (),
	nthReturnedWith: (number, any) -> (),
	toBe: (any) -> (),
	toBeCalled: () -> (),
	toBeCalledTimes: (number) -> (),
	toBeCalledWith: (...any) -> (),
	toBeCloseTo: (number, precision: number?) -> (),
	toBeDefined: () -> (),
	toBeFalsy: () -> (),
	toBeGreaterThan: (number) -> (),
	toBeGreaterThanOrEqual: (number) -> (),
	toBeInstanceOf: (any) -> (),
	toBeLessThan: (number) -> (),
	toBeLessThanOrEqual: (number) -> (),
	toBeNaN: () -> (),
	toBeNil: () -> (),
	toBeNull: () -> (),
	toBeTruthy: () -> (),
	toBeUndefined: () -> (),
	toContain: (any) -> (),
	toContainEqual: (any) -> (),
	toEqual: (any) -> (),
	toHaveBeenCalled: () -> (),
	toHaveBeenCalledTimes: (number) -> (),
	toHaveBeenCalledWith: (...any) -> (),
	toHaveBeenLastCalledWith: (...any) -> (),
	toHaveBeenNthCalledWith: (number, ...any) -> (),
	toHaveLastReturnedWith: (any) -> (),
	toHaveLength: (number) -> (),
	toHaveNthReturnedWith: (number, any) -> (),
	toHaveProperty: (string | { string }, value: any?) -> (),
	toHaveReturned: () -> (),
	toHaveReturnedTimes: (number) -> (),
	toHaveReturnedWith: (any) -> (),
	toMatch: (any) -> (),
	toMatchInlineSnapshot: (string?) -> (),
	toMatchInstance: (any) -> (),
	toMatchObject: (any) -> (),
	toMatchSnapshot: (propertiesOrHint: any?, hint: string?) -> (),
	toReturn: () -> (),
	toReturnTimes: (number) -> (),
	toReturnWith: (any) -> (),
	toStrictEqual: (any) -> (),
	toThrow: (any?) -> (),
	toThrowError: (any?) -> (),
	toThrowErrorMatchingInlineSnapshot: (string?) -> (),
	toThrowErrorMatchingSnapshot: () -> (),
}

type AsymmetricMatchers = {
	arrayContaining: ({ any }) -> any,
	callable: () -> any,
	closeTo: (number, precision: number?) -> any,
	objectContaining: ({ [any]: any }) -> any,
	stringContaining: (string) -> any,
	stringMatching: (any) -> any,
}

export type Expect = typeof(setmetatable(
	{} :: {
		addSnapshotSerializer: (any) -> (),
		any: (any) -> any,
		anything: () -> any,
		arrayContaining: ({ any }) -> any,
		assertions: (number) -> (),
		callable: () -> any,
		closeTo: (number, precision: number?) -> any,
		extend: ({ [string]: (...any) -> any }) -> (),
		getState: () -> any,
		hasAssertions: () -> (),
		never: AsymmetricMatchers,
		nothing: () -> any,
		objectContaining: ({ [any]: any }) -> any,
		setState: (any) -> (),
		stringContaining: (string) -> any,
		stringMatching: (any) -> any,
	},
	{} :: { __call: (self: any, actual: any) -> Matchers }
))

type ModuleName = ModuleScript | string

export type Jest = {
	advanceTimersByTime: (milliseconds: number) -> (),
	advanceTimersToNextTimer: (steps: number?) -> (),
	clearAllMocks: () -> Jest,
	clearAllTimers: () -> (),
	doMock: (module: ModuleName, factory: (() -> any)?) -> Jest,
	dontMock: (module: ModuleName) -> Jest,
	-- Returns the mock, then a plain function that calls it.
	fn: <A..., R...>(implementation: ((A...) -> R...)?) -> (any, (A...) -> R...),
	getEngineFrameTime: () -> number,
	getRealSystemTime: () -> DateTime,
	getTimerCount: () -> number,
	globalEnv: any,
	isMockFunction: (any) -> boolean,
	isolateModules: (() -> ()) -> Jest,
	mock: (module: ModuleName, factory: (() -> any)?, options: { virtual: boolean? }?) -> Jest,
	mocked: <T>(item: T, deep: boolean?) -> any,
	requireActual: (module: ModuleName) -> any,
	requireMock: (module: ModuleName) -> any,
	resetAllMocks: () -> Jest,
	resetModules: () -> Jest,
	restoreAllMocks: () -> Jest,
	retryTimes: (count: number, options: any?) -> Jest,
	runAllTimers: () -> (),
	runOnlyPendingTimers: () -> (),
	setEngineFrameTime: (milliseconds: number) -> (),
	setMock: (module: ModuleName, exports: any) -> Jest,
	setSystemTime: (now: (number | DateTime)?) -> (),
	setTimeout: (milliseconds: number) -> Jest,
	spyOn: (object: any, method: any) -> any,
	unmock: (module: ModuleName) -> Jest,
	useFakeTimers: () -> Jest,
	useRealTimers: () -> Jest,
}

type Hook = (body: TestBody, timeout: number?) -> ()

export type JestGlobals = {
	afterAll: Hook,
	afterEach: Hook,
	beforeAll: Hook,
	beforeEach: Hook,
	describe: Describe,
	expect: Expect,
	-- `expect` with room for matchers added through `expect.extend`.
	expectExtended: any,
	fdescribe: Describable,
	fit: Test,
	it: It,
	jest: Jest,
	test: It,
	xdescribe: Describable,
	xit: Test,
	xtest: Test,
}

local packages: any = script.Parent
return (require(packages._Index.JestGlobals) :: any) :: JestGlobals
