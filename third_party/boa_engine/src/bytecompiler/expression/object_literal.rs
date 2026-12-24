use crate::{
    JsString,
    bytecompiler::{Access, ByteCompiler, FunctionSpec, MethodKind, Register},
    property::PropertyKey,
};
use boa_ast::{
    Expression,
    expression::literal::{ObjectLiteral, PropertyDefinition},
    property::{MethodDefinitionKind, PropertyName},
};
use boa_interner::Sym;
use thin_vec::ThinVec;

/// How many properties an object is given at once at most, since each takes a register.
const AT_ONCE: usize = 24;

/// The name of a property that has nothing but a value.
fn plain_name(property: &PropertyDefinition) -> Option<Sym> {
    match property {
        PropertyDefinition::IdentifierReference(ident) => Some(ident.sym()),
        PropertyDefinition::Property(PropertyName::Literal(name), _) => Some(name.sym()),
        _ => None,
    }
}

impl ByteCompiler<'_> {
    /// How many properties at the start of an object can be put into it all at once: those
    /// that have nothing but a value, each under a name of its own that is not a number.
    fn plain_properties(&self, literal: &ObjectLiteral) -> usize {
        let mut names = Vec::new();
        for property in literal.properties().iter().take(AT_ONCE) {
            let Some(name) = plain_name(property) else {
                break;
            };
            let text = self.interner.resolve_expect(name).into_common::<JsString>(false);
            if name == Sym::__PROTO__
                || names.contains(&name)
                || matches!(PropertyKey::from(text), PropertyKey::Index(_))
            {
                break;
            }
            names.push(name);
        }
        names.len()
    }

    /// Makes an object of its first properties. Nobody can tell that it came after their
    /// values, since none of those can get at it.
    fn compile_plain_properties(&mut self, properties: &[PropertyDefinition], dst: &Register) {
        let values = self.register_allocator.alloc_run(properties.len());
        for (property, value) in properties.iter().zip(&values) {
            match property {
                PropertyDefinition::IdentifierReference(ident) => {
                    self.access_get(Access::Variable { name: *ident }, value);
                }
                PropertyDefinition::Property(_, expr) => self.compile_expr(expr, value),
                _ => {}
            }
        }
        let first = self.ic.len() as u32;
        for name in properties.iter().filter_map(plain_name) {
            self.cache_of_name(name);
        }
        self.bytecode.emit_store_object(
            dst.variable(),
            values[0].variable(),
            first.into(),
            (properties.len() as u32).into(),
        );
        for value in values {
            self.register_allocator.dealloc(value);
        }
    }

    pub(crate) fn compile_object_literal(&mut self, literal: &ObjectLiteral, dst: &Register) {
        let plain = self.plain_properties(literal);
        if plain > 1 {
            self.compile_plain_properties(&literal.properties()[..plain], dst);
        } else {
            self.bytecode.emit_store_empty_object(dst.variable());
        }
        let done = if plain > 1 { plain } else { 0 };

        for property in &literal.properties()[done..] {
            match property {
                PropertyDefinition::IdentifierReference(ident) => {
                    let value = self.register_allocator.alloc();
                    self.access_get(Access::Variable { name: *ident }, &value);
                    let index = self.cache_of_name(ident.sym());
                    self.bytecode.emit_define_own_property_by_name(
                        dst.variable(),
                        value.variable(),
                        index.into(),
                    );
                    self.register_allocator.dealloc(value);
                }
                PropertyDefinition::Property(name, expr) => match name {
                    PropertyName::Literal(name) => {
                        let value = self.register_allocator.alloc();
                        self.compile_expr(expr, &value);
                        if *name == Sym::__PROTO__ && !self.json_parse {
                            self.bytecode
                                .emit_set_prototype(dst.variable(), value.variable());
                        } else {
                            let index = self.cache_of_name(name.sym());
                            self.bytecode.emit_define_own_property_by_name(
                                dst.variable(),
                                value.variable(),
                                index.into(),
                            );
                        }
                        self.register_allocator.dealloc(value);
                    }
                    PropertyName::Computed(name_node) => {
                        let key = self.register_allocator.alloc();
                        self.compile_expr(name_node, &key);
                        self.bytecode
                            .emit_to_property_key(key.variable(), key.variable());
                        let function = self.register_allocator.alloc();
                        self.compile_expr(expr, &function);
                        if expr.is_anonymous_function_definition() {
                            self.bytecode.emit_set_function_name(
                                function.variable(),
                                key.variable(),
                                0u32.into(),
                            );
                        }
                        self.bytecode.emit_define_own_property_by_value(
                            function.variable(),
                            key.variable(),
                            dst.variable(),
                        );
                        self.register_allocator.dealloc(key);
                        self.register_allocator.dealloc(function);
                    }
                },
                PropertyDefinition::MethodDefinition(m) => {
                    let kind = match m.kind() {
                        MethodDefinitionKind::Get => MethodKind::Get,
                        MethodDefinitionKind::Set => MethodKind::Set,
                        _ => MethodKind::Ordinary,
                    };
                    match m.name() {
                        PropertyName::Literal(name) => {
                            let method = self.object_method(m.into(), kind);
                            self.bytecode
                                .emit_set_home_object(method.variable(), dst.variable());
                            let index = self.get_or_insert_name(name.sym());
                            match kind {
                                MethodKind::Get => self.bytecode.emit_set_property_getter_by_name(
                                    dst.variable(),
                                    method.variable(),
                                    index.into(),
                                ),
                                MethodKind::Set => self.bytecode.emit_set_property_setter_by_name(
                                    dst.variable(),
                                    method.variable(),
                                    index.into(),
                                ),
                                MethodKind::Ordinary => {
                                    let index = self.cache_of_name(name.sym());
                                    self.bytecode.emit_define_own_property_by_name(
                                        dst.variable(),
                                        method.variable(),
                                        index.into(),
                                    );
                                }
                            }
                            self.register_allocator.dealloc(method);
                        }
                        PropertyName::Computed(name_node) => {
                            self.compile_object_literal_computed_method(
                                name_node,
                                m.into(),
                                kind,
                                dst,
                            );
                        }
                    }
                }
                PropertyDefinition::SpreadObject(expr) => {
                    let source = self.register_allocator.alloc();
                    self.compile_expr(expr, &source);
                    self.bytecode.emit_copy_data_properties(
                        dst.variable(),
                        source.variable(),
                        ThinVec::new(),
                    );
                    self.register_allocator.dealloc(source);
                }
                PropertyDefinition::CoverInitializedName(_, _) => {
                    unreachable!("invalid assignment pattern in object literal")
                }
            }
        }
    }

    fn compile_object_literal_computed_method(
        &mut self,
        expr: &Expression,
        function: FunctionSpec<'_>,
        kind: MethodKind,
        object: &Register,
    ) {
        let key = self.register_allocator.alloc();
        self.compile_expr(expr, &key);

        self.bytecode
            .emit_to_property_key(key.variable(), key.variable());

        let method = self.object_method(function, kind);
        let value: u32 = match kind {
            MethodKind::Get => 1,
            MethodKind::Set => 2,
            MethodKind::Ordinary => 0,
        };

        self.bytecode
            .emit_set_function_name(method.variable(), key.variable(), value.into());
        self.bytecode
            .emit_set_home_object(method.variable(), object.variable());

        match kind {
            MethodKind::Get => self.bytecode.emit_set_property_getter_by_value(
                method.variable(),
                key.variable(),
                object.variable(),
            ),
            MethodKind::Set => self.bytecode.emit_set_property_setter_by_value(
                method.variable(),
                key.variable(),
                object.variable(),
            ),
            MethodKind::Ordinary => self.bytecode.emit_define_own_property_by_value(
                method.variable(),
                key.variable(),
                object.variable(),
            ),
        }

        self.register_allocator.dealloc(key);
        self.register_allocator.dealloc(method);
    }
}
