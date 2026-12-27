//! 自动补货（0.2.0 起纯客户端；0.3.0 起加入自动补不死图腾）。
//!
//! 手上那摞用完（方块放完、食物吃完）或工具磨穿的瞬间，从背包存储格（9..35）先找同样的
//! 一份，其次找快捷栏，用原版"数字键换格"的那一下点击把它换到手上。
//!
//! 0.1.x 只走服务端 `ServerHost`，所以别人家的服上没有这个包就整包静默：既没有通道，
//! 也没有半个客户端钩子。0.2.0 把整件事交给客户端自己做——读自己的背包，发一次原版
//! 容器点击。没有自定义通道，进任何服都不参与 payload 协商；服务器照常校验那次点击，
//! 它不认就把状态打回来，下一 tick 再看一眼。
//!
//! 0.3.0：副手空着而背包/快捷栏里有不死图腾时，自动把图腾换到副手；图腾被消耗掉、
//! 副手再次空出来后，下一 tick 立刻补下一个。副手里放着别的物品时不会去替换。

mod refill;

use mod_api::{ClientHost, ClientTickPostEvent, Hooks};

#[derive(Default)]
struct Refill;

#[mod_api::horizon_mod]
impl Hooks for Refill {
    /// 每个客户端 tick 之后一次：看一眼手上有东西没有，空了就换一格进来。
    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        refill::tick(host);
    }
}
