use std::future::Future;

use crate::error::Error;
use crate::state::ConnectionState;

pub trait PoolableConnection: Sized + Send + 'static {
    type Config: Clone + Send + Sync + 'static;

    fn connect(config: &Self::Config) -> impl Future<Output = Result<Self, Error>> + Send;

    fn state(&self) -> ConnectionState;

    fn is_in_transaction(&self) -> bool;

    fn recover(&mut self) -> impl Future<Output = Result<(), Error>> + Send;

    fn ping(&mut self) -> impl Future<Output = Result<(), Error>> + Send;

    fn reset(&mut self) -> impl Future<Output = Result<(), Error>> + Send;

    fn close(self) -> impl Future<Output = ()> + Send;
}
