local Lyra = require(script.Parent.Parent.Packages.Lyra)
local LyraPackage = script.Parent.Parent.Packages._Index["paradoxum-games_lyra@0.6.0"].lyra
local MockDataStoreService = require(LyraPackage.MockDataStoreService)
local MockMemoryStoreService = require(LyraPackage.MockMemoryStoreService)

return {
	MockDataStoreService = MockDataStoreService,
	MockMemoryStoreService = MockMemoryStoreService,
	MigrationStep = Lyra.MigrationStep,
	createPlayerStore = Lyra.createPlayerStore,
	setLogLevel = Lyra.setLogLevel,
}
