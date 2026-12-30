//! スレッドの優先度（macOS の QoS）の引き継ぎ（#808）。
//!
//! `std::thread` で作ったスレッドは既定の QoS になり、作った側の QoS（利用者が待っている要求は高い）を引き継がない。
//! 要求の一部を別のスレッドに任せるとき、混んでいる機械で後回しにされないよう、同じ QoS にする。

/// 呼んだスレッドの QoS
#[derive(Clone, Copy)]
pub(crate) struct ThreadQos(#[cfg(target_os = "macos")] libc::c_uint);

#[cfg(target_os = "macos")]
unsafe extern "C" {
    // `<sys/qos.h>` と `<pthread/qos.h>`。libc crate にない。
    // SAFETY（`safe fn` の根拠）: どちらもポインタを渡さず、呼んだスレッドだけに効く。不正な値はエラーが返るだけ
    safe fn qos_class_self() -> libc::c_uint;
    safe fn pthread_set_qos_class_self_np(
        class: libc::c_uint,
        relative_priority: libc::c_int,
    ) -> libc::c_int;
}

/// `QOS_CLASS_UTILITY`（利用者が待っていない仕事）
#[cfg(target_os = "macos")]
const QOS_CLASS_UTILITY: libc::c_uint = 0x11;

#[cfg(target_os = "macos")]
impl ThreadQos {
    /// 利用者が待っていない裏の仕事の QoS
    pub(crate) fn utility() -> ThreadQos {
        ThreadQos(QOS_CLASS_UTILITY)
    }

    pub(crate) fn current() -> ThreadQos {
        ThreadQos(qos_class_self())
    }

    /// 呼んだスレッドをこの QoS にする。できなければ（未指定など）既定のまま
    pub(crate) fn apply(self) {
        const SAME_PRIORITY: libc::c_int = 0;
        let _ = pthread_set_qos_class_self_np(self.0, SAME_PRIORITY);
    }
}

/// macOS 以外では何もしない
#[cfg(not(target_os = "macos"))]
impl ThreadQos {
    pub(crate) fn utility() -> ThreadQos {
        ThreadQos()
    }

    pub(crate) fn current() -> ThreadQos {
        ThreadQos()
    }

    pub(crate) fn apply(self) {}
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    // 既定と違い、テストのスレッドを上げない
    use super::{QOS_CLASS_UTILITY as UTILITY, ThreadQos};

    #[test]
    fn a_spawned_thread_can_take_over_the_class() {
        let seen = std::thread::spawn(|| {
            ThreadQos(UTILITY).apply();
            let qos = ThreadQos::current();
            std::thread::spawn(move || {
                let before = ThreadQos::current().0;
                qos.apply();
                (before, ThreadQos::current().0)
            })
            .join()
            .unwrap()
        })
        .join()
        .unwrap();
        assert_ne!(seen.0, UTILITY, "std does not inherit the class");
        assert_eq!(seen.1, UTILITY);
    }
}
