# relate-common

Shared building blocks for the `relate` drivers: the error model, connection
state, secrets that are wiped on drop, exact `Decimal` and `Interval` types,
TLS setup and the trait the pool uses to manage connections.

Most users depend on `relate-sql` instead of this crate.
