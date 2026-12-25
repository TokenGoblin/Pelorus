use crate::{
    Context,
    builtins::OrdinaryObject,
    object::{ObjectStorage, shape::slot::SlotAttributes},
    vm::{
        inline_cache::Chain,
        opcode::{IndexOperand, Operation, RegisterOperand},
    },
};

/// `StoreEmptyObject` implements the Opcode Operation for `Opcode::StoreEmptyObject`
///
/// Operation:
///  - Store empty object `{}` in dst.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StoreEmptyObject;

impl StoreEmptyObject {
    #[inline(always)]
    pub(crate) fn operation(dst: RegisterOperand, context: &mut Context) {
        let o = context
            .intrinsics()
            .templates()
            .ordinary_object()
            .create(OrdinaryObject, ObjectStorage::default());
        context.vm.set_register(dst.into(), o.into());
    }
}

/// `StoreObject` implements the Opcode Operation for `Opcode::StoreObject`
///
/// Operation:
///  - Store an object with these properties in dst.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StoreObject;

impl StoreObject {
    #[inline(always)]
    pub(crate) fn operation(
        (dst, first, ic_index, count): (RegisterOperand, RegisterOperand, IndexOperand, IndexOperand),
        context: &mut Context,
    ) {
        let values = context.vm.take_registers(first.into(), count.into());
        let ic = usize::from(ic_index);
        let code = context.vm.frame().code_block();
        let template = context.intrinsics().templates().ordinary_object();

        // What the place gave its last object, it gives this one.
        if let Some(shape) = code.ic[ic].grown_from(template.shape()) {
            let object = template.create_grown(shape, OrdinaryObject, values);
            context.vm.set_register(dst.into(), object.into());
            return;
        }

        let object = template.create(OrdinaryObject, ObjectStorage::with_capacity(values.len()));
        for (ic, value) in code.ic[ic..].iter().zip(values.iter().cloned()) {
            object.borrow_mut().properties_mut().append(
                ic.name.clone().into(),
                value,
                SlotAttributes::WRITABLE
                    | SlotAttributes::ENUMERABLE
                    | SlotAttributes::CONFIGURABLE,
            );
        }
        code.ic[ic].set_grown(
            template.shape().clone().into(),
            Chain::default(),
            object.borrow().shape().clone(),
        );
        context.vm.set_register(dst.into(), object.into());
    }
}

impl Operation for StoreObject {
    const NAME: &'static str = "StoreObject";
    const INSTRUCTION: &'static str = "INST - StoreObject";
    const COST: u8 = 4;
}

impl Operation for StoreEmptyObject {
    const NAME: &'static str = "StoreEmptyObject";
    const INSTRUCTION: &'static str = "INST - StoreEmptyObject";
    const COST: u8 = 1;
}
