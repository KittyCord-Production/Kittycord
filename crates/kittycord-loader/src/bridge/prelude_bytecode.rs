use std::ffi::CString;
use std::mem::MaybeUninit;
use std::slice;

use rquickjs::{Ctx, Error, FromJs, Function, Result, Value, qjs};

pub(super) struct PreludeBytecode(Vec<u8>);

impl PreludeBytecode {
    pub(super) fn compile(ctx: &Ctx<'_>, source: &str) -> Result<Self> {
        let source = CString::new(source)?;
        let context = ctx.as_raw().as_ptr();
        let flags = qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_STRICT | qjs::JS_EVAL_FLAG_COMPILE_ONLY;
        // SAFETY: the source is NUL-terminated, and the supplied length excludes that terminator.
        let compiled = unsafe {
            qjs::JS_Eval(
                context,
                source.as_ptr(),
                source.as_bytes().len() as _,
                c"eval_script".as_ptr(),
                flags as _,
            )
        };
        // SAFETY: the tag check does not dereference the value.
        if unsafe { qjs::JS_IsException(compiled) } {
            return Err(Error::Exception);
        }
        // SAFETY: JS_Eval returned an owned value in this context.
        let compiled = unsafe { Value::from_raw(ctx.clone(), compiled) };
        let mut size = MaybeUninit::uninit();
        // SAFETY: QuickJS borrows the compiled value and initializes size on success.
        let buffer = unsafe {
            qjs::JS_WriteObject(
                context,
                size.as_mut_ptr(),
                compiled.as_raw(),
                qjs::JS_WRITE_OBJ_BYTECODE as _,
            )
        };
        if buffer.is_null() {
            return Err(Error::Exception);
        }
        // SAFETY: QuickJS owns the buffer and supplied its initialized length.
        let bytes = unsafe { slice::from_raw_parts(buffer, size.assume_init() as usize) }.to_vec();
        // SAFETY: JS_WriteObject allocated the buffer with this context's allocator.
        unsafe { qjs::js_free(context, buffer.cast()) };
        Ok(Self(bytes))
    }

    pub(super) fn evaluate<'js>(&self, ctx: &Ctx<'js>) -> Result<Function<'js>> {
        let context = ctx.as_raw().as_ptr();
        // SAFETY: this private type is created by compiling the embedded prelude with QuickJS.
        let compiled = unsafe {
            qjs::JS_ReadObject(
                context,
                self.0.as_ptr(),
                self.0.len() as _,
                qjs::JS_READ_OBJ_BYTECODE as _,
            )
        };
        // SAFETY: the tag check does not dereference the value.
        if unsafe { qjs::JS_IsException(compiled) } {
            return Err(Error::Exception);
        }
        // SAFETY: JS_EvalFunction takes ownership of the decoded compiled script.
        let value = unsafe { qjs::JS_EvalFunction(context, compiled) };
        // SAFETY: the tag check does not dereference the value.
        if unsafe { qjs::JS_IsException(value) } {
            return Err(Error::Exception);
        }
        // SAFETY: JS_EvalFunction returned an owned value in this context.
        Function::from_js(ctx, unsafe { Value::from_raw(ctx.clone(), value) })
    }
}
