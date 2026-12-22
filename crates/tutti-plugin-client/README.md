# tutti-plugin-client

Using CLAP and VST 3 plugins that run in a server process of their own (`tutti-plugin-server`), so that a plugin that
crashes or hangs ends that process and not the app. It is not a security sandbox: the server has the user's rights.

So far a plugin is loaded and used inactive: ports, parameters, state and notices.

## Licence

MIT or Apache-2.0, at your option.
