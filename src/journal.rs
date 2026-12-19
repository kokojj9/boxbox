//! 단계의 기록. 끝난 단계는 결과를 남기고, 다시 시작하면 남은 결과를 읽어 건너뛴다.
//! 결과는 JSON으로 남기고 읽을 때 단계의 형식(steps)으로 바꾼다. 남은 결과를 읽지 못하면 건너뛰거나 다시 하지 않고 멈춘다.
use crate::clock::now;
use crate::fault::{Fault, Res, other};
use serde_json::{Value, json};

/// 몇 번째 고치기의 어느 단계인지. 고치기와 상관없는 단계는 0번이다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key<'a>(pub usize, pub &'a str);

pub trait Journal {
    fn recall(&self, key: Key) -> Res<Option<Value>>;
    fn begin(&mut self, key: Key) -> Res<()>;
    fn record(&mut self, key: Key, value: &Value) -> Res<()>;
}

/// 끝난 단계의 결과.
pub fn recalled<T>(journal: &dyn Journal, key: Key) -> Res<Option<T>>
where
    T: TryFrom<Value>,
    Fault: From<T::Error>,
{
    let Some(value) = journal.recall(key)? else { return Ok(None) };
    match T::try_from(value) {
        Ok(found) => Ok(Some(found)),
        Err(error) => other(format!("저장된 {} 기록을 읽지 못함: {}", key.1, Fault::from(error))),
    }
}

/// 아직 하지 않은 단계만 한다. 실패하면 기록하지 않아 다음에 다시 한다.
pub fn once<T>(journal: &mut dyn Journal, key: Key, work: impl FnOnce() -> Res<T>) -> Res<T>
where
    T: Clone + Into<Value> + TryFrom<Value>,
    Fault: From<T::Error>,
{
    if let Some(found) = recalled(journal, key)? {
        return Ok(found);
    }
    journal.begin(key)?;
    let value = work()?;
    journal.record(key, &value.clone().into())?;
    Ok(value)
}

/// 프로그램이 끝나면 없어지는 기록. 시험에 쓴다.
#[derive(Default)]
pub struct Memory {
    pub steps: Vec<Value>,
}

impl Journal for Memory {
    fn recall(&self, Key(attempt, step): Key) -> Res<Option<Value>> {
        Ok(self.steps.iter().find(|row| row["attempt"] == attempt && row["step"] == step).map(|row| row["value"].clone()))
    }

    fn begin(&mut self, Key(attempt, step): Key) -> Res<()> {
        println!("[boxbox] {step}{}", if attempt > 1 { format!(" ({attempt}번째)") } else { String::new() });
        Ok(())
    }

    fn record(&mut self, Key(attempt, step): Key, value: &Value) -> Res<()> {
        self.steps.push(json!({"attempt": attempt, "step": step, "at": now("%H:%M:%S"), "value": value}));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::Problems;

    #[test]
    fn finished_step_is_not_repeated_and_failed_step_is() {
        let (mut journal, mut count) = (Memory::default(), 0);
        for _ in 0..2 {
            assert!(once(&mut journal, Key(1, "a"), || other::<Value>("끊김")).is_err());
        }
        for _ in 0..3 {
            let value = once(&mut journal, Key(1, "a"), || {
                count += 1;
                Ok(json!(count))
            });
            assert_eq!(value.unwrap(), json!(1));
        }
        assert_eq!(once(&mut journal, Key(2, "a"), || Ok(json!("다른 회차"))).unwrap(), json!("다른 회차"));
    }

    #[test]
    fn unreadable_record_stops_without_doing_the_step_again() {
        let mut journal = Memory::default();
        journal.steps.push(json!({"attempt": 1, "step": "a", "at": "10:00:00", "value": {"a": 1}}));
        let found = once(&mut journal, Key(1, "a"), || -> Res<Problems> { panic!("다시 하지 않는다") });
        assert!(matches!(found, Err(Fault::Other(message)) if message.contains("a 기록을 읽지 못함")));
        assert_eq!(once(&mut journal, Key(2, "a"), || Ok(Problems(vec!["가".into()]))).unwrap(), Problems(vec!["가".into()]));
        assert_eq!(journal.steps[1]["value"], json!(["가"]));
    }
}
