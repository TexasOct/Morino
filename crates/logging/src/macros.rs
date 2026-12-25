//! Convenience syntax over reviewed static schemas and the existing safe facade.

/// Declare owner-local schemas and their inventory together. Field kinds use the
/// existing finite `FieldKind` vocabulary; `[FIELDS]` reuses a reviewed field slice.
///
/// ```
/// morino_logging::events! {
///     pub static INVENTORY = {
///         pub SAVED: Info, "morino::files", "files.save.example", "File saved", {
///             "duration_ms" => Unsigned,
///             "outcome" => Label(&["completed", "cancelled"])
///         };
///     }
/// }
/// morino_logging::validate_inventory(INVENTORY).unwrap();
/// ```
#[macro_export]
macro_rules! events {
    ($inventory_vis:vis static $inventory:ident = {
        $( $vis:vis $name:ident: $level:ident, $target:expr, $event:expr, $message:expr,
           $fields:tt $( advisory $advisory:tt )? ; )*
    }) => {
        $( $vis static $name: $crate::EventSpec = $crate::events!(@limit
            $crate::EventSpec::new($target, $crate::Level::$level, $event, $message,
                $crate::events!(@fields $fields)) $(, $advisory)?
        ); )*
        $inventory_vis static $inventory: &[&$crate::EventSpec] = &[$(&$name),*];
    };
    (@fields { $( $field:literal => $kind:ident $(($argument:expr))? ),* $(,)? }) => {
        &[$($crate::FieldSpec::new($field, $crate::FieldKind::$kind $(($argument))?)),*]
    };
    (@fields [$fields:expr]) => { $fields };
    (@limit $spec:expr) => { $spec };
    (@limit $spec:expr, true) => { $spec.with_advisory_limit() };
    (@limit $spec:expr, false) => { $spec };
}

/// Emit through the current explicit `LogScope`, or use `logger: ..., context: ...;`.
/// Values are evaluated inside the safe facade's lazy field closure. No formatting,
/// raw-error, or arbitrary Serialize syntax is accepted.
///
/// ```
/// # use morino_logging::{EventSpec, Level};
/// # static EVENT: EventSpec = EventSpec::new("morino::app", Level::Info, "app.example", "Example", &[]);
/// assert_eq!(morino_logging::event!(&EVENT), morino_logging::EmitOutcome::MissingScope);
/// ```
#[macro_export]
macro_rules! event {
    (@emit $level:expr; logger: $logger:expr, context: $context:expr; $spec:expr, $fields:expr) => {{
        let logger = $logger;
        let context = $context;
        let spec: &'static $crate::EventSpec = $spec;
        $crate::emit_checked(logger, context, spec, $level, |fields| ($fields)(fields))
    }};
    (@emit $level:expr; $spec:expr, $fields:expr) => {{
        let spec: &'static $crate::EventSpec = $spec;
        $crate::emit_scoped(spec, $level, |fields| ($fields)(fields))
    }};
    (@fields $fields:ident; $( $name:ident = $kind:ident($value:expr) ),* $(,)?) => {
        $( $fields.$kind(::core::stringify!($name), $value); )*
    };
    (logger: $logger:expr, context: $context:expr; $spec:expr $(, $name:ident = $kind:ident($value:expr))* $(,)?) => {
        $crate::event!(@emit ::core::option::Option::None; logger: $logger, context: $context; $spec, |fields: &mut $crate::EventFields| {
            let _ = &fields;
            $crate::event!(@fields fields; $($name = $kind($value)),*);
        })
    };
    (logger: $logger:expr, context: $context:expr; $spec:expr, $fields:expr) => {
        $crate::event!(@emit ::core::option::Option::None; logger: $logger, context: $context; $spec, $fields)
    };
    ($spec:expr $(, $name:ident = $kind:ident($value:expr))* $(,)?) => {
        $crate::event!(@emit ::core::option::Option::None; $spec, |fields: &mut $crate::EventFields| {
            let _ = &fields;
            $crate::event!(@fields fields; $($name = $kind($value)),*);
        })
    };
    ($spec:expr, $fields:expr) => { $crate::event!(@emit ::core::option::Option::None; $spec, $fields) };
}

/// INFO convenience; a non-INFO schema returns `LevelMismatch` without evaluating fields.
#[macro_export]
macro_rules! info { ($($input:tt)*) => { $crate::__level_event!($crate::Level::Info; $($input)*) }; }
/// WARN convenience; schema severity stays authoritative.
#[macro_export]
macro_rules! warn { ($($input:tt)*) => { $crate::__level_event!($crate::Level::Warn; $($input)*) }; }
/// ERROR convenience; schema severity stays authoritative.
#[macro_export]
macro_rules! error { ($($input:tt)*) => { $crate::__level_event!($crate::Level::Error; $($input)*) }; }
/// DEBUG convenience; schema severity stays authoritative.
#[macro_export]
macro_rules! debug { ($($input:tt)*) => { $crate::__level_event!($crate::Level::Debug; $($input)*) }; }
/// TRACE convenience; schema severity stays authoritative.
#[macro_export]
macro_rules! trace { ($($input:tt)*) => { $crate::__level_event!($crate::Level::Trace; $($input)*) }; }

#[doc(hidden)]
#[macro_export]
macro_rules! __level_event {
    ($level:expr; logger: $logger:expr, context: $context:expr; $spec:expr $(, $name:ident = $kind:ident($value:expr))* $(,)?) => {
        $crate::event!(@emit ::core::option::Option::Some($level); logger: $logger, context: $context; $spec, |fields: &mut $crate::EventFields| {
            let _ = &fields;
            $crate::event!(@fields fields; $($name = $kind($value)),*);
        })
    };
    ($level:expr; logger: $logger:expr, context: $context:expr; $spec:expr, $fields:expr) => {
        $crate::event!(@emit ::core::option::Option::Some($level); logger: $logger, context: $context; $spec, $fields)
    };
    ($level:expr; $spec:expr $(, $name:ident = $kind:ident($value:expr))* $(,)?) => {
        $crate::event!(@emit ::core::option::Option::Some($level); $spec, |fields: &mut $crate::EventFields| {
            let _ = &fields;
            $crate::event!(@fields fields; $($name = $kind($value)),*);
        })
    };
    ($level:expr; $spec:expr, $fields:expr) => { $crate::event!(@emit ::core::option::Option::Some($level); $spec, $fields) };
}
