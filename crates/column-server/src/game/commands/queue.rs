//! Очередь команд (`ExecutionContext`): функции, `return` и предел длины цепочки.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use super::execute::Sink;
use super::{Dimensions, Source, translate};
use crate::command::args::Context;
use crate::command::function::{FunctionCommand, Return};
use crate::command::{self, Command};
use crate::rules::Rule;

/// Права, с которыми разбираются и выполняются функции (`function-permission-level`).
pub(super) const FUNCTION_LEVEL: u8 = 2;

pub(super) type Commands = Arc<Vec<Arc<Command>>>;

/// Кто ждет итог функции или кадра (`CommandResultCallback`).
#[derive(Clone, Default)]
pub(super) struct Consumer {
    /// `execute store` вызвавшего.
    pub stores: Vec<Sink>,
    /// Кому и про какую функцию сказать, что она вернула.
    pub announce: Option<(Rc<Source>, String)>,
    /// Общая сумма нескольких функций.
    pub total: Option<Rc<RefCell<Option<i32>>>>,
    /// `execute if function`: прошедшие добавляют себя в список.
    pub pass: Option<Rc<Pass>>,
    /// Кадр выше при `return run`.
    pub parent: Option<Rc<Consumer>>,
}

pub(super) struct Pass {
    pub source: Source,
    /// `if` ждет ненулевой итог, `unless` нулевой.
    pub expected: bool,
    pub passed: Rc<RefCell<Vec<Source>>>,
}

/// Кадр вызова: куда уходит `return` и что он отбрасывает.
pub(super) struct Frame {
    pub depth: usize,
    pub returns: Consumer,
    /// `return` убирает из очереди все, что не мельче этого.
    pub discard: usize,
}

/// Обертки, которые ваниль не считает за выполненную команду и которые сами решают, что делать
/// с несколькими ветками при `return run`.
pub(super) fn wraps(command: &Command) -> bool {
    matches!(
        command,
        Command::Execute(_)
            | Command::Return(_)
            | Command::Function(FunctionCommand::Call { .. })
    )
}

pub(super) enum Task {
    Command {
        command: Arc<Command>,
        source: Box<Source>,
        /// Это `return run`: итог команды возвращает кадр.
        returning: bool,
    },
    Call {
        commands: Commands,
        source: Box<Source>,
        returns: Consumer,
        /// `return` внутри отбрасывает кадр вызывающего (`return run function`).
        own: bool,
    },
    /// Отдать сумму тем, кто ждал несколько функций разом.
    Total {
        stores: Vec<Sink>,
        total: Rc<RefCell<Option<i32>>>,
    },
    /// Функции кончились без `return`: это неудача.
    Fallthrough,
    /// Отдельный кадр под условие `if function`.
    Isolated {
        functions: Vec<Commands>,
        source: Box<Source>,
        pass: Rc<Pass>,
    },
    /// Остаток цепочки `execute` после условия-функции.
    Resume {
        chain: Arc<crate::command::execute::Chain>,
        from: usize,
        sources: Rc<RefCell<Vec<Source>>>,
        origin: Box<Source>,
        forked: bool,
        returning: bool,
    },
}

#[derive(Default)]
pub(in crate::game) struct Queue {
    pending: VecDeque<(Rc<Frame>, Task)>,
    /// Поставленное текущей задачей: пойдет вперед очереди в том же порядке.
    fresh: Vec<(Rc<Frame>, Task)>,
    /// Кадр и признак `return run` задачи, которая идет сейчас.
    pub(super) frame: Option<Rc<Frame>>,
    pub(super) returning: bool,
    /// Сколько еще команд можно выполнить.
    pub(super) quota: i32,
    running: bool,
}

impl Queue {
    pub(super) fn frame(&self) -> Rc<Frame> {
        self.frame.clone().unwrap_or_else(|| {
            Rc::new(Frame {
                depth: 0,
                returns: Consumer::default(),
                discard: 0,
            })
        })
    }

    /// Ставит задачу в тот же кадр, что и текущая.
    pub(super) fn next(&mut self, task: Task) {
        let frame = self.frame();
        self.fresh.push((frame, task));
    }

    fn discard(&mut self, depth: usize) {
        self.pending.retain(|(frame, _)| frame.depth < depth);
    }

    fn advance(&mut self) {
        while let Some(entry) = self.fresh.pop() {
            self.pending.push_front(entry);
        }
    }
}

impl Dimensions<'_, '_> {
    /// Выполняет задачу и все, что она за собой поставит.
    pub(super) fn drain(&mut self, first: Task) {
        self.queue.next(first);
        if self.queue.running {
            return;
        }
        self.queue.running = true;
        self.queue.quota = self.shared.rules.get(Rule::MaxCommandSequenceLength);
        self.queue.advance();
        while let Some((frame, task)) = self.queue.pending.pop_front() {
            if self.queue.quota <= 0 {
                let limit = self.shared.rules.get(Rule::MaxCommandSequenceLength);
                eprintln!("команды остановлены: выполнено {limit}, это предел");
                self.queue.pending.clear();
                break;
            }
            self.queue.frame = Some(frame);
            self.run_task(task);
            self.queue.advance();
        }
        self.queue.frame = None;
        self.queue.returning = false;
        self.queue.running = false;
    }

    /// Итог уходит всем, кто его ждал.
    pub(super) fn consume(&mut self, to: &Consumer, success: bool, result: i32) {
        if let Some((caller, id)) = &to.announce {
            let args = vec![id.clone().into(), super::number(result)];
            self.report(caller, translate("commands.function.result", args));
        }
        if let Some(total) = &to.total {
            let mut total = total.borrow_mut();
            *total = Some(total.unwrap_or(0).wrapping_add(result));
        }
        if let Some(pass) = &to.pass
            && (result != 0) == pass.expected
        {
            pass.passed.borrow_mut().push(pass.source.clone());
        }
        self.store_results(&to.stores, success, result);
        if let Some(parent) = &to.parent {
            self.consume(parent, success, result);
        }
    }

    /// `return`: отдает итог кадра и отбрасывает остаток.
    fn leave(&mut self, success: bool, result: i32) {
        let frame = self.queue.frame();
        self.consume(&frame.returns, success, result);
        self.queue.discard(frame.discard);
    }

    fn run_task(&mut self, task: Task) {
        match task {
            Task::Command {
                command,
                source,
                returning,
            } => {
                if !wraps(&command) {
                    self.queue.quota -= 1;
                }
                self.queue.returning = returning;
                self.run_one(*source, &command, returning);
            }
            Task::Call {
                commands,
                source,
                returns,
                own,
            } => {
                self.queue.quota -= 1;
                let parent = self.queue.frame();
                let depth = parent.depth + 1;
                let discard = if own { parent.discard } else { depth };
                let frame = Rc::new(Frame {
                    depth,
                    returns,
                    discard,
                });
                for command in commands.iter() {
                    let task = Task::Command {
                        command: Arc::clone(command),
                        source: source.clone(),
                        returning: false,
                    };
                    self.queue.fresh.push((Rc::clone(&frame), task));
                }
            }
            Task::Total { stores, total } => {
                let total = *total.borrow();
                if let Some(total) = total {
                    self.store_results(&stores, true, total);
                }
            }
            Task::Fallthrough => self.leave(false, 0),
            Task::Isolated {
                functions,
                source,
                pass,
            } => {
                let depth = self.queue.frame().depth + 1;
                let frame = Rc::new(Frame {
                    depth,
                    returns: Consumer {
                        pass: Some(pass),
                        ..Consumer::default()
                    },
                    discard: depth,
                });
                for commands in functions {
                    let task = Task::Call {
                        commands,
                        source: source.clone(),
                        returns: frame.returns.clone(),
                        own: true,
                    };
                    self.queue.fresh.push((Rc::clone(&frame), task));
                }
                self.queue.fresh.push((frame, Task::Fallthrough));
            }
            Task::Resume {
                chain,
                from,
                sources,
                origin,
                forked,
                returning,
            } => {
                let sources = std::mem::take(&mut *sources.borrow_mut());
                self.queue.returning = returning;
                self.run_stages(&chain, from, sources, &origin, forked);
            }
        }
    }

    fn run_one(&mut self, source: Source, command: &Command, returning: bool) {
        match command {
            Command::Execute(chain) => {
                let chain = Arc::new(chain.clone());
                let forked = source.forked;
                self.run_stages(&chain, 0, vec![source.clone()], &source, forked);
            }
            Command::Return(Return::Value(value)) => {
                self.finish(&source, Ok(*value));
                self.leave(true, *value);
            }
            Command::Return(Return::Fail) => {
                self.store_results(&source.stores, false, 0);
                self.leave(false, 0);
            }
            Command::Return(Return::Run(inner)) => {
                let discard = self.queue.frame().discard;
                self.queue.discard(discard);
                self.queue.next(Task::Command {
                    command: Arc::new((**inner).clone()),
                    source: Box::new(source),
                    returning: true,
                });
            }
            command => {
                let shared = self.shared;
                let resources = |registry: &str, name: &str| super::known(shared, registry, name);
                let context = Context {
                    data: &shared.world.blocks,
                    selectors: source.level >= 2,
                    resources: &resources,
                };
                self.deferred = false;
                let outcome = self.perform(&source, command.clone(), &context);
                // отложенная команда доложит об итоге сама
                if std::mem::take(&mut self.deferred) {
                    return;
                }
                let (success, result) = match &outcome {
                    Ok(result) => (true, *result),
                    Err(_) => (false, 0),
                };
                self.finish(&source, outcome);
                if returning {
                    let frame = self.queue.frame();
                    self.consume(&frame.returns, success, result);
                }
            }
        }
    }

    /// Разбор строки функции: с правами функций и именами из реестров.
    pub(super) fn parse_line(&self, line: &str) -> Result<Command, String> {
        let shared = self.shared;
        let resources = |registry: &str, name: &str| super::known(shared, registry, name);
        let context = Context {
            data: &shared.world.blocks,
            selectors: true,
            resources: &resources,
        };
        command::parse(&shared.commands, line, FUNCTION_LEVEL, &context)
            .map_err(|e| shared.language.render(&e.message))
    }
}
