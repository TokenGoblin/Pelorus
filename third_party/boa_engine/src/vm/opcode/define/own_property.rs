use crate::{
    Context, JsNativeError, JsResult,
    object::{internal_methods::InternalMethodPropertyContext, shape::slot::SlotAttributes},
    property::{PropertyDescriptor, PropertyKey},
    vm::{
        inline_cache::{Chain, Hit},
        opcode::{IndexOperand, Operation, RegisterOperand},
    },
};

/// `DefineOwnPropertyByName` implements the Opcode Operation for `Opcode::DefineOwnPropertyByName`
///
/// Operation:
///  - Defines a own property of an object by name.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DefineOwnPropertyByName;

impl DefineOwnPropertyByName {
    #[inline(always)]
    pub(crate) fn operation(
        (object, value, index): (RegisterOperand, RegisterOperand, IndexOperand),
        context: &mut Context,
    ) -> JsResult<()> {
        let value = context.vm.get_register(value.into()).clone();
        let object = match context.vm.get_register(object.into()).as_object() {
            Some(object) => object,
            None => {
                let object = context.vm.get_register(object.into()).clone();
                object.to_object(context)?
            }
        };
        let ic = &context.vm.frame().code_block().ic[usize::from(index)];

        // OPTIMIZATION: an object that lacks the property just gets it.
        if object.vtable().plain_names {
            let mut object = object.borrow_mut();
            if object.extensible {
                if let Some(Hit::Grow(grown)) = ic.get(object.shape()) {
                    let properties = object.properties_mut();
                    properties.storage.push(value);
                    properties.shape = grown;
                    return Ok(());
                }
                let name: PropertyKey = ic.name.clone().into();
                if !matches!(name, PropertyKey::Index(_)) && object.shape().lookup(&name).is_none()
                {
                    let before = object.shape().clone();
                    object.properties_mut().append(
                        name,
                        value,
                        SlotAttributes::WRITABLE
                            | SlotAttributes::ENUMERABLE
                            | SlotAttributes::CONFIGURABLE,
                    );
                    ic.set_grown(before, Chain::default(), object.shape().clone());
                    return Ok(());
                }
            }
        }
        let name: PropertyKey = ic.name.clone().into();

        object.__define_own_property__(
            &name,
            PropertyDescriptor::builder()
                .value(value.clone())
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            &mut InternalMethodPropertyContext::new(context),
        )?;
        Ok(())
    }
}

impl Operation for DefineOwnPropertyByName {
    const NAME: &'static str = "DefineOwnPropertyByName";
    const INSTRUCTION: &'static str = "INST - DefineOwnPropertyByName";
    const COST: u8 = 4;
}

/// `DefineOwnPropertyByValue` implements the Opcode Operation for `Opcode::DefineOwnPropertyByValue`
///
/// Operation:
///  - Defines a own property of an object by value.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DefineOwnPropertyByValue;

impl DefineOwnPropertyByValue {
    #[inline(always)]
    pub(crate) fn operation(
        (value, key, object): (RegisterOperand, RegisterOperand, RegisterOperand),
        context: &mut Context,
    ) -> JsResult<()> {
        let value = context.vm.get_register(value.into()).clone();
        let key = context.vm.get_register(key.into()).clone();
        let object = context.vm.get_register(object.into()).clone();
        let object = object.to_object(context)?;
        let key = key.to_property_key(context)?;
        let success = object.__define_own_property__(
            &key,
            PropertyDescriptor::builder()
                .value(value.clone())
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            &mut InternalMethodPropertyContext::new(context),
        )?;
        if !success {
            return Err(JsNativeError::typ()
                .with_message("failed to defined own property")
                .into());
        }
        Ok(())
    }
}

impl Operation for DefineOwnPropertyByValue {
    const NAME: &'static str = "DefineOwnPropertyByValue";
    const INSTRUCTION: &'static str = "INST - DefineOwnPropertyByValue";
    const COST: u8 = 4;
}
