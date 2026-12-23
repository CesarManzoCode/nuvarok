//! `/proc/sys`: los ajustes que leen las bibliotecas de C, `systemd`, los
//! navegadores, Go, Java y Wine. Solo se puede escribir lo que tiene efecto;
//! lo demás es de solo lectura, como en un contenedor.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::sinc::Una;

use super::maquina;
use super::motor::{Arbol, NodoV, cap};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;

const FIJOS: &[(&str, &str)] = &[
    ("abi/vsyscall32", "0"),
    ("fs/aio-max-nr", "65536"),
    ("fs/aio-nr", "0"),
    ("fs/epoll/max_user_watches", "1048576"),
    ("fs/file-max", "9223372036854775807"),
    ("fs/file-nr", "1024\t0\t9223372036854775807"),
    ("fs/inode-nr", "0\t0"),
    ("fs/inotify/max_queued_events", "16384"),
    ("fs/inotify/max_user_instances", "8192"),
    ("fs/inotify/max_user_watches", "524288"),
    ("fs/mqueue/msg_default", "10"),
    ("fs/mqueue/msg_max", "10"),
    ("fs/mqueue/msgsize_default", "8192"),
    ("fs/mqueue/msgsize_max", "8192"),
    ("fs/mqueue/queues_max", "256"),
    ("fs/nr_open", "1048576"),
    ("fs/overflowgid", "65534"),
    ("fs/overflowuid", "65534"),
    ("fs/pipe-max-size", "1048576"),
    ("fs/pipe-user-pages-soft", "16384"),
    ("fs/protected_fifos", "1"),
    ("fs/protected_hardlinks", "1"),
    ("fs/protected_regular", "2"),
    ("fs/protected_symlinks", "1"),
    ("fs/suid_dumpable", "0"),
    ("kernel/cap_last_cap", "40"),
    ("kernel/core_pattern", "core"),
    ("kernel/core_uses_pid", "0"),
    ("kernel/dmesg_restrict", "1"),
    ("kernel/kptr_restrict", "1"),
    ("kernel/msgmax", "8192"),
    ("kernel/msgmnb", "16384"),
    ("kernel/msgmni", "32000"),
    ("kernel/ngroups_max", "65536"),
    ("kernel/ostype", "Linux"),
    ("kernel/overflowgid", "65534"),
    ("kernel/overflowuid", "65534"),
    ("kernel/perf_event_paranoid", "4"),
    ("kernel/printk", "4\t4\t1\t7"),
    ("kernel/pty/max", "4096"),
    ("kernel/random/entropy_avail", "256"),
    ("kernel/random/poolsize", "256"),
    ("kernel/random/urandom_min_reseed_secs", "60"),
    ("kernel/random/write_wakeup_threshold", "256"),
    ("kernel/randomize_va_space", "2"),
    ("kernel/sched_autogroup_enabled", "0"),
    ("kernel/seccomp/actions_avail", "kill_process kill_thread trap errno trace log allow"),
    ("kernel/sem", "32000\t1024000000\t500\t32000"),
    ("kernel/shmall", "18446744073692774399"),
    ("kernel/shmmax", "18446744073692774399"),
    ("kernel/shmmni", "4096"),
    ("kernel/sysrq", "0"),
    ("kernel/tainted", "0"),
    ("kernel/unprivileged_bpf_disabled", "2"),
    // Aquí no hay espacios de nombres de usuario.
    ("kernel/unprivileged_userns_clone", "0"),
    ("kernel/version", "#1 SMP PREEMPT_DYNAMIC"),
    ("kernel/yama/ptrace_scope", "1"),
    ("net/core/netdev_max_backlog", "1000"),
    ("net/core/optmem_max", "131072"),
    ("net/core/rmem_default", "212992"),
    ("net/core/rmem_max", "212992"),
    ("net/core/somaxconn", "4096"),
    ("net/core/wmem_default", "212992"),
    ("net/core/wmem_max", "212992"),
    ("net/ipv4/ip_forward", "0"),
    ("net/ipv4/ip_local_port_range", "32768\t60999"),
    ("net/ipv4/ip_unprivileged_port_start", "1024"),
    ("net/ipv4/ping_group_range", "0\t2147483647"),
    ("net/ipv4/tcp_fin_timeout", "60"),
    ("net/ipv4/tcp_keepalive_intvl", "75"),
    ("net/ipv4/tcp_keepalive_probes", "9"),
    ("net/ipv4/tcp_keepalive_time", "7200"),
    ("net/ipv4/tcp_rmem", "4096\t131072\t6291456"),
    ("net/ipv4/tcp_wmem", "4096\t16384\t4194304"),
    ("net/ipv6/bindv6only", "0"),
    ("user/max_user_namespaces", "0"),
    ("vm/dirty_background_ratio", "10"),
    ("vm/dirty_ratio", "20"),
    ("vm/max_map_count", "1048576"),
    ("vm/mmap_min_addr", "65536"),
    ("vm/nr_hugepages", "0"),
    ("vm/overcommit_memory", "0"),
    ("vm/overcommit_ratio", "50"),
    ("vm/page-cluster", "0"),
    ("vm/swappiness", "60"),
];

/// Un UUID de versión 4 al azar.
fn uuid() -> Res<String> {
    let mut b = [0u8; 16];
    nv::llamada::azar_obtener(&mut b).map_err(Errno::from)?;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let mut s = String::new();
    for (i, v) in b.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            s.push('-');
        }
        s.push_str(&format!("{v:02x}"));
    }
    Ok(s)
}

/// El mismo durante toda la sesión.
static ARRANQUE: Una<String> = Una::new();

fn equipo(h: &Hilo) -> String {
    let n = h.proceso.mundo.equipo.tomar().clone();
    if n.is_empty() { crate::sistema::nombre_equipo() } else { n }
}

fn fijar_equipo(h: &Hilo, datos: &[u8]) -> Res<()> {
    if !h.credenciales().puede(cap::ADMINISTRAR) {
        return Err(Errno::EPERM);
    }
    let texto = core::str::from_utf8(datos).map_err(|_| Errno::EINVAL)?;
    let nombre = texto.lines().next().unwrap_or("");
    if nombre.len() > 64 {
        return Err(Errno::EINVAL);
    }
    *h.proceso.mundo.equipo.tomar() = String::from(nombre);
    Ok(())
}

fn renglon(t: String) -> Res<Vec<u8>> {
    Ok(format!("{t}\n").into_bytes())
}

pub fn poner(a: &mut Arbol) {
    for (ruta, valor) in FIJOS {
        a.poner(&format!("sys/{ruta}"), NodoV::fijo(0o444, format!("{valor}\n")));
    }
    a.poner("sys/kernel/osrelease", NodoV::fijo(0o444, format!("{}\n", crate::sistema::VERSION)));
    let maximo = format!("{}\n", crate::proceso::PID_MAXIMO);
    a.poner("sys/kernel/pid_max", NodoV::fijo(0o444, maximo));
    a.poner("sys/kernel/hostname", NodoV::escribible(0o644, |h| renglon(equipo(h)), fijar_equipo));
    a.poner("sys/kernel/domainname", NodoV::fijo(0o444, "(none)\n"));
    a.poner("sys/kernel/random/uuid", NodoV::texto(0o444, |_| renglon(uuid()?)));
    a.poner(
        "sys/kernel/random/boot_id",
        NodoV::texto(0o444, |_| {
            if let Some(u) = ARRANQUE.obtener() {
                return renglon(u.clone());
            }
            let nuevo = uuid()?;
            renglon(ARRANQUE.obtener_o_iniciar(|| nuevo).clone())
        }),
    );
    a.poner(
        "sys/kernel/threads-max",
        NodoV::texto(0o444, |_| {
            // Como Linux: un hilo por cada 8 páginas de 4 KiB de cada 2 marcos.
            renglon(format!("{}", (maquina::natural("memoria/total")? >> 17).max(1024)))
        }),
    );
    a.poner(
        "sys/vm/min_free_kbytes",
        NodoV::texto(0o444, |_| renglon(format!("{}", maquina::natural("memoria/emergencia/objetivo")? / 1024))),
    );
}
