
export type EviRequest = {
	method: string,
	path: string,
	params: { [string]: string },
	query: { [string]: string },
	headers: { [string]: string },
	body: string,
}

export type EviResponse = {
	status: number?,
	headers: { [string]: string }?,
	body: (string | buffer)?,
}

export type EviHandler = (request: EviRequest) -> (string | buffer | EviResponse)?

export type EviServer = {
	name: string,
	options: { [string]: any },
	url: string,
	get: (path: string, handler: EviHandler) -> (),
	post: (path: string, handler: EviHandler) -> (),
	put: (path: string, handler: EviHandler) -> (),
	patch: (path: string, handler: EviHandler) -> (),
	delete: (path: string, handler: EviHandler) -> (),
}

export type EviStudio = {
	name: string,
	options: { [string]: any },
	url: string,
	-- Any, because Roblox's types here are those for games, which leave most of it out.
	plugin: any,
}
