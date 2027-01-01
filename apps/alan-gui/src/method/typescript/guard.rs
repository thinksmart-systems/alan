//! The interpreter uses heap-backed frames. Meter outstanding guest
//! function bodies, including suspended ones, independently of fuel.
use nshs::{
    Diagnostics, HostError, HostModule,
    diagnostics::Span,
    syntax::{
        SyntaxTransform,
        ast::*,
        visit::{self, VisitMut},
    },
};
use std::{cell::Cell, rc::Rc};

pub const PRELUDE: &str = r#"
import { enter as __enter, leave as __leave } from "host:frames";
function __writable<T>(receiver: T): T {
  if (Object.isFrozen(receiver)) throw new TypeError("Read-only object");
  return receiver;
}
"#;

pub fn frames(bytes: usize) -> HostModule {
    // Logical accounting, not a measurement of the interpreter's native stack.
    let limit = bytes / 1024;
    let depth = Rc::new(Cell::new(0_usize));
    let used = depth.clone();
    HostModule::new("host:frames")
        .func("enter", move || {
            if depth.get() >= limit {
                return Err(HostError::type_error("Call depth exceeded"));
            }
            depth.set(depth.get() + 1);
            Ok(())
        })
        .func("leave", move || used.set(used.get().saturating_sub(1)))
}

pub struct Globals;
impl SyntaxTransform for Globals {
    fn transform(&self, _: &str, _: &str, module: &mut Module) -> Diagnostics {
        // Only instrument the checked function. Keep the adapter outside
        // the user's scope and avoid transforming the VM's own libraries.
        for item in &mut module.items {
            if let Item::Function(f) = item
                && f.name.name == "__evaluate"
            {
                visit::walk_fn(&mut Guest, f);
            }
        }
        Diagnostics::new()
    }
}

fn call(name: &str, args: Vec<Expr>, span: Span) -> Expr {
    let callee = Expr {
        kind: ExprKind::Ident(Ident {
            name: name.into(),
            span,
        }),
        span,
    };
    Expr {
        kind: ExprKind::Call {
            callee: Box::new(callee),
            optional: false,
            type_args: vec![],
            args,
        },
        span,
    }
}

fn guard(block: &mut Block) {
    let span = block.span;
    let step = |name| Stmt {
        kind: StmtKind::Expr(call(name, vec![], span)),
        span,
    };
    let body = Block {
        stmts: std::mem::take(&mut block.stmts),
        span,
    };
    let finally = Some(Block {
        stmts: vec![step("__leave")].into(),
        span,
    });
    let run = Stmt {
        kind: StmtKind::Try {
            body,
            catch: None,
            finally,
        },
        span,
    };
    block.stmts = vec![step("__enter"), run].into();
}

// After the untouched source passes checking, convert a tuple through
// the VM's dynamic value boundary before narrowing its elements.
// In nshs 0.0.2 an implicit conversion from a tuple of dynamic values
// to typed arrays can otherwise silently produce incorrect numbers.
fn materialize(value: &mut Expr) {
    let span = value.span;
    let v = std::mem::replace(
        value,
        Expr {
            kind: ExprKind::Null,
            span,
        },
    );
    value.kind = ExprKind::As {
        expr: Box::new(v),
        ty: TypeExpr::Named(Ident {
            name: "any".into(),
            span,
        }),
    };
}

struct Guest;
impl VisitMut for Guest {
    fn visit_fn(&mut self, f: &mut FnDecl) {
        visit::walk_fn(self, f);
        guard(&mut f.body);
    }
    fn visit_method(&mut self, m: &mut MethodDecl) {
        visit::walk_method(self, m);
        if let Some(b) = &mut m.body {
            guard(b)
        }
    }
    fn visit_ctor(&mut self, c: &mut CtorDecl) {
        visit::walk_ctor(self, c);
        guard(&mut c.body);
    }
    fn visit_lambda(&mut self, l: &mut Lambda) {
        visit::walk_lambda(self, l);
        if let LambdaBody::Expr(e) = &mut l.body {
            let span = e.span;
            let value = std::mem::replace(
                &mut **e,
                Expr {
                    kind: ExprKind::Null,
                    span,
                },
            );
            let ret = Stmt {
                kind: StmtKind::Return(Some(value)),
                span,
            };
            l.body = LambdaBody::Block(Block {
                stmts: vec![ret].into(),
                span,
            });
        }
        if let LambdaBody::Block(b) = &mut l.body {
            guard(b)
        }
    }
    fn visit_stmt(&mut self, statement: &mut Stmt) {
        // After checking the original program, give an inferred, mutable
        // null initializer a dynamic storage slot. nshs 0.0.2 otherwise
        // traps on a checked assignment from a dynamic value (e.g. a
        // caught error). Explicit annotations and constants are unchanged.
        if let StmtKind::Let {
            kind: LetKind::Let | LetKind::Var,
            ty,
            init:
                Some(Expr {
                    kind: ExprKind::Null,
                    span,
                }),
            ..
        } = &mut statement.kind
            && ty.is_none()
        {
            *ty = Some(TypeExpr::Named(Ident {
                name: "any".into(),
                span: *span,
            }));
        }
        visit::walk_stmt(self, statement);
        match &mut statement.kind {
            StmtKind::LetPattern {
                ty: Some(_),
                pattern: Pattern::Array { .. },
                init,
                ..
            }
            | StmtKind::Let {
                ty: Some(TypeExpr::Tuple(..)),
                init: Some(init),
                ..
            } => materialize(init),
            _ => {}
        }
    }
    fn visit_expr(&mut self, expr: &mut Expr) {
        // nshs otherwise resolves globalThis.Date directly to the intrinsic.
        if let ExprKind::Ident(id) = &mut expr.kind
            && id.name == "globalThis"
        {
            id.name = "__scope".into();
        }
        visit::walk_expr(self, expr);
        if let ExprKind::As {
            expr,
            ty: TypeExpr::Tuple(..),
        } = &mut expr.kind
        {
            materialize(expr);
        }
        // The VM records frozen identity but does not reject writes.
        let target = match &mut expr.kind {
            ExprKind::Assign { target, .. } | ExprKind::Update { target, .. } => target,
            ExprKind::Unary {
                op: UnaryOp::Delete,
                expr: target,
            } => target,
            _ => return,
        };
        if let ExprKind::Member { object, .. } | ExprKind::Index { object, .. } = &mut target.kind {
            let span = object.span;
            let receiver = std::mem::replace(
                &mut **object,
                Expr {
                    kind: ExprKind::Null,
                    span,
                },
            );
            **object = call("__writable", vec![receiver], span);
        }
    }
}
