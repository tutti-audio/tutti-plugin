# tutti-plugin-child

Two small calls for running audio plugins in a second process, which matter on Windows only: a
child that crashes shows no dialog, and a child may put its window in front. On other systems both
do nothing.

It is a part of `tutti-plugin`'s scanner, client and server. An app has no need for it: use
[`tutti-plugin`](../tutti-plugin).

## License

MIT or Apache-2.0, at your option.
