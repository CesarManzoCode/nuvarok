//! El volcado completo de un procesador virtual, para cuando el invitado hace
//! algo que no se puede atender (D-035).

use alloc::format;
use alloc::string::String;
use core::fmt::Write;

use biblioteca::interfaz::virtualizacion::SegmentoInvitado;

use super::decodificador::Segmento;
use super::paginacion::traducir;
use super::procesador::Vcpu;
use crate::interfaz::MemoriaInvitado;

fn nombre_de_salida(codigo: u64) -> &'static str {
    match codigo {
        0x00..=0x1F => "acceso a CR",
        0x20..=0x3F => "acceso a DR",
        0x40..=0x5F => "excepción",
        0x64 => "ventana de interrupción",
        0x72 => "CPUID",
        0x78 => "HLT",
        0x7B => "puertos",
        0x7C => "MSR",
        0x7D => "cambio de tarea",
        0x7F => "apagado (triple fallo)",
        0x400 => "fallo de la tabla anidada",
        u64::MAX => "estado inválido",
        _ => "otra",
    }
}

impl Vcpu<'_> {
    pub fn volcado(&mut self, motivo: &str) -> String {
        let (bytes, n) = self.instruccion();
        let mut t = format!("procesador virtual {}: {}\n", self.id, motivo);
        let u = self.ultima;
        let g = &self.g;
        let s = &self.s;
        let _ = writeln!(
            t,
            "última salida {:#x} ({}) info1 {:#x} info2 {:#x} física {:#x} siguiente {:#x}",
            u.codigo,
            nombre_de_salida(u.codigo),
            u.info1,
            u.info2,
            u.direccion_fisica,
            u.rip_siguiente
        );
        let _ = writeln!(t, "rip {:016x} rflags {:016x} modo {:?} cpl {}", g.rip, g.rflags, self.modo(), s.cpl);
        let _ = writeln!(t, "rax {:016x} rbx {:016x} rcx {:016x} rdx {:016x}", g.rax, g.rbx, g.rcx, g.rdx);
        let _ = writeln!(t, "rsi {:016x} rdi {:016x} rbp {:016x} rsp {:016x}", g.rsi, g.rdi, g.rbp, g.rsp);
        let _ = writeln!(t, "r8  {:016x} r9  {:016x} r10 {:016x} r11 {:016x}", g.r8, g.r9, g.r10, g.r11);
        let _ = writeln!(t, "r12 {:016x} r13 {:016x} r14 {:016x} r15 {:016x}", g.r12, g.r13, g.r14, g.r15);
        let _ = writeln!(t, "cr0 {:x} cr2 {:x} cr3 {:x} cr4 {:x} cr8 {:x} efer {:x} dr6 {:x} dr7 {:x}", s.cr0, s.cr2, s.cr3, s.cr4, s.cr8, s.efer, s.dr6, s.dr7);
        let seg = |x: &SegmentoInvitado| format!("{:04x} base {:x} límite {:x} atributos {:03x}", x.selector, x.base, x.limite, x.atributos);
        for (nombre, x) in [("cs", &s.cs), ("ss", &s.ss), ("ds", &s.ds), ("es", &s.es), ("fs", &s.fs), ("gs", &s.gs), ("tr", &s.tr), ("ldtr", &s.ldtr)] {
            let _ = writeln!(t, "{} {}", nombre, seg(x));
        }
        let _ = writeln!(t, "gdtr {:x}:{:x} idtr {:x}:{:x}", s.gdtr.base, s.gdtr.limite, s.idtr.base, s.idtr.limite);
        let _ = writeln!(t, "evento por inyectar {:x} sombra {} nmi {}/{}", self.ev.inyectar, self.ev.sombra, self.ev.nmi_pendiente, self.ev.nmi_bloqueadas);
        let _ = writeln!(t, "código en rip: {:02x?}", &bytes[..n]);
        t.push_str("pila:");
        let paso = if s.efer & (1 << 10) != 0 { 8 } else { 4 };
        for i in 0..8u64 {
            let l = self.lineal(Segmento::Ss, self.g.rsp.wrapping_add(i * paso));
            let mut b = [0u8; 8];
            let valor = traducir(&self.placa.ram, &self.s, l, false, false)
                .ok()
                .filter(|&f| MemoriaInvitado::leer(&*self.placa.ram, f, &mut b[..paso as usize]).is_ok());
            match valor {
                Some(_) => {
                    let _ = write!(t, " {:x}", u64::from_le_bytes(b));
                }
                None => t.push_str(" ?"),
            }
        }
        t.push('\n');
        t.push_str(&self.placa.resumen());
        t
    }
}
