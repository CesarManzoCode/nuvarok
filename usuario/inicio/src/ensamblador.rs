//! Ensamblador mínimo de x86_64 para los programas de prueba que se cargan en
//! procesos hijos: solo las instrucciones que hacen falta, cada una con su
//! codificación exacta.

use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::Llamada;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reg {
    Rax = 0,
    Rcx = 1,
    Rdx = 2,
    Rbx = 3,
    Rsp = 4,
    Rbp = 5,
    Rsi = 6,
    Rdi = 7,
    R8 = 8,
    R9 = 9,
    R10 = 10,
    R11 = 11,
    R12 = 12,
    R13 = 13,
    R14 = 14,
    R15 = 15,
}

/// Registros de los argumentos de una llamada, en orden.
const ARGUMENTOS: [Reg; 6] = [Reg::Rdi, Reg::Rsi, Reg::Rdx, Reg::R10, Reg::R8, Reg::R9];

/// Código de máquina en construcción.
#[derive(Clone, Debug, Default)]
pub struct Codigo {
    bytes: Vec<u8>,
}

impl Codigo {
    pub fn nuevo() -> Codigo {
        Codigo { bytes: Vec::new() }
    }

    /// Desplazamiento donde caerá la próxima instrucción.
    pub fn posicion(&self) -> u64 {
        self.bytes.len() as u64
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Bytes tal cual.
    pub fn emitir(&mut self, datos: &[u8]) {
        self.bytes.extend_from_slice(datos);
    }

    /// Rellena con `int3` hasta el desplazamiento dado (si ya se pasó, nada).
    pub fn rellenar_hasta(&mut self, posicion: usize) {
        while self.bytes.len() < posicion {
            self.bytes.push(0xCC);
        }
    }

    /// Prefijo REX si hace falta (`w`: operando de 64 bits).
    fn rex(&mut self, w: bool, reg: Reg, base: Reg) {
        let valor = 0x40 | (u8::from(w) << 3) | (((reg as u8) >> 3) << 2) | ((base as u8) >> 3);
        if valor != 0x40 {
            self.bytes.push(valor);
        }
    }

    /// ModRM (y SIB y desplazamiento) de un operando `[base + desplazamiento]`.
    fn modrm_memoria(&mut self, reg: Reg, base: Reg, desplazamiento: i8) {
        let rm = (base as u8) & 7;
        let con_desplazamiento = desplazamiento != 0 || rm == 5;
        let modo = if con_desplazamiento { 0x40 } else { 0x00 };
        self.bytes.push(modo | (((reg as u8) & 7) << 3) | rm);
        if rm == 4 {
            self.bytes.push(0x24);
        }
        if con_desplazamiento {
            self.bytes.push(desplazamiento as u8);
        }
    }

    /// `mov destino, imm64`.
    pub fn mov_imm(&mut self, destino: Reg, valor: u64) {
        self.bytes.push(0x48 | ((destino as u8) >> 3));
        self.bytes.push(0xB8 | ((destino as u8) & 7));
        self.bytes.extend_from_slice(&valor.to_le_bytes());
    }

    /// `mov destino, origen`.
    pub fn mov_rr(&mut self, destino: Reg, origen: Reg) {
        self.rex(true, origen, destino);
        self.bytes.push(0x89);
        self.bytes
            .push(0xC0 | (((origen as u8) & 7) << 3) | ((destino as u8) & 7));
    }

    /// `add destino, origen`.
    pub fn add_rr(&mut self, destino: Reg, origen: Reg) {
        self.rex(true, origen, destino);
        self.bytes.push(0x01);
        self.bytes
            .push(0xC0 | (((origen as u8) & 7) << 3) | ((destino as u8) & 7));
    }

    /// `mov [base + desplazamiento], origen` (64 bits).
    pub fn mov_mem_reg(&mut self, base: Reg, desplazamiento: i8, origen: Reg) {
        self.rex(true, origen, base);
        self.bytes.push(0x89);
        self.modrm_memoria(origen, base, desplazamiento);
    }

    /// `mov destino, [base + desplazamiento]` (64 bits).
    pub fn mov_reg_mem(&mut self, destino: Reg, base: Reg, desplazamiento: i8) {
        self.rex(true, destino, base);
        self.bytes.push(0x8B);
        self.modrm_memoria(destino, base, desplazamiento);
    }

    /// `mov dword [base + desplazamiento], imm32`.
    pub fn mov_mem32_imm(&mut self, base: Reg, desplazamiento: i8, valor: u32) {
        self.rex(false, Reg::Rax, base);
        self.bytes.push(0xC7);
        self.modrm_memoria(Reg::Rax, base, desplazamiento);
        self.bytes.extend_from_slice(&valor.to_le_bytes());
    }

    /// `mov byte [base + desplazamiento], imm8`.
    pub fn mov_mem8_imm(&mut self, base: Reg, desplazamiento: i8, valor: u8) {
        self.rex(false, Reg::Rax, base);
        self.bytes.push(0xC6);
        self.modrm_memoria(Reg::Rax, base, desplazamiento);
        self.bytes.push(valor);
    }

    pub fn syscall(&mut self) {
        self.bytes.extend_from_slice(&[0x0F, 0x05]);
    }

    pub fn ud2(&mut self) {
        self.bytes.extend_from_slice(&[0x0F, 0x0B]);
    }

    /// `jmp $`: se queda en el sitio para siempre.
    pub fn bucle(&mut self) {
        self.bytes.extend_from_slice(&[0xEB, 0xFE]);
    }

    /// `xor edx, edx; xor ecx, ecx; div rcx`: división entre cero (#DE).
    pub fn dividir_entre_cero(&mut self) {
        self.bytes
            .extend_from_slice(&[0x31, 0xD2, 0x31, 0xC9, 0x48, 0xF7, 0xF1]);
    }

    /// `mov rax, [0]`: acceso a la dirección nula (#PF).
    pub fn leer_direccion_nula(&mut self) {
        self.bytes
            .extend_from_slice(&[0x48, 0x8B, 0x04, 0x25, 0x00, 0x00, 0x00, 0x00]);
    }

    /// Una llamada al núcleo con hasta 6 argumentos; el resultado queda en `rax`.
    pub fn llamar<const N: usize>(&mut self, llamada: Llamada, argumentos: [u64; N]) {
        const { assert!(N <= 6, "una llamada lleva a lo más 6 argumentos") };
        for (registro, valor) in ARGUMENTOS.iter().zip(argumentos.iter()) {
            self.mov_imm(*registro, *valor);
        }
        self.mov_imm(Reg::Rax, llamada.numero());
        self.syscall();
    }

    /// Guarda `rax` (64 bits) en una dirección absoluta (usa `r11`).
    pub fn guardar_rax(&mut self, direccion: u64) {
        self.mov_imm(Reg::R11, direccion);
        self.mov_mem_reg(Reg::R11, 0, Reg::Rax);
    }

    /// Guarda un valor de 32 bits en una dirección absoluta (usa `r11`).
    pub fn guardar_dword(&mut self, direccion: u64, valor: u32) {
        self.mov_imm(Reg::R11, direccion);
        self.mov_mem32_imm(Reg::R11, 0, valor);
    }

    /// Guarda un byte en una dirección absoluta (usa `r11`).
    pub fn guardar_byte(&mut self, direccion: u64, valor: u8) {
        self.mov_imm(Reg::R11, direccion);
        self.mov_mem8_imm(Reg::R11, 0, valor);
    }

    /// Termina el proceso con el código dado.
    pub fn salir(&mut self, codigo: i64) {
        self.llamar(Llamada::ProcesoSalir, [codigo as u64]);
        self.bucle();
    }

    /// Termina el proceso con `rax` (resultado de la llamada anterior) como código.
    pub fn salir_con_rax(&mut self) {
        self.mov_rr(Reg::Rdi, Reg::Rax);
        self.mov_imm(Reg::Rax, Llamada::ProcesoSalir.numero());
        self.syscall();
        self.bucle();
    }
}
