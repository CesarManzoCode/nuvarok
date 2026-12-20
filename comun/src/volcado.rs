//! Formato del volcado de memoria de un fallo del núcleo.
//!
//! Cuando el núcleo cae a la pantalla de fallos, guarda un volcado en la
//! región persistente que reserva el cargador (`InfoArranque.registro_previo`,
//! desde el MiB 1). En el arranque siguiente el núcleo lo valida y se lo
//! entrega a `inicio` como memoria de solo lectura con el papel
//! `papel::VOLCADO_PREVIO`. Este módulo es el formato, igual para el núcleo
//! (que lo escribe) y para los programas (que lo leen con `Volcado::analizar`).
//!
//! # Disposición (todo little endian)
//!
//! ```text
//! 0      cabecera (128 bytes)
//! 128    tabla de secciones: MAX_SECCIONES entradas de 32 bytes
//! 4224   datos de las secciones, una tras otra (cada una alineada a 16)
//! ```
//!
//! ## Cabecera
//!
//! | Desplazamiento | Tipo | Campo |
//! |---|---|---|
//! | 0 | u64 | firma `NVKVOL01` |
//! | 8 | u32 | versión (1) |
//! | 12 | u32 | tamaño de la cabecera (128) |
//! | 16 | u64 | tamaño total del volcado en bytes |
//! | 24 | u64 | suma de verificación de los bytes 128..tamaño |
//! | 32 | u64 | suma de verificación de la cabecera (con este campo en 0) |
//! | 40 | i64 | instante monotónico del fallo en nanosegundos |
//! | 48 | u64 | TSC del fallo |
//! | 56 | u32 | CPU dueña del fallo |
//! | 60 | u32 | cantidad de secciones |
//! | 64 | u32 | causa (`causa::*`) |
//! | 68 | u32 | vector (excepciones) |
//! | 72 | u64 | código de error del procesador |
//! | 80 | u64 | rip del fallo |
//! | 88 | u64 | cr2 |
//! | 96 | u64 | rsp del fallo |
//! | 104 | u32 | CPU en línea |
//! | 108 | u32 | reservado (0) |
//! | 112 | u64 × 2 | reservado (0) |
//!
//! ## Entrada de la tabla de secciones (`Seccion`, 32 bytes)
//!
//! | Desplazamiento | Tipo | Campo |
//! |---|---|---|
//! | 0 | u32 | tipo (`seccion::*`) |
//! | 4 | u32 | índice (qué CPU, qué página, ...) |
//! | 8 | u64 | desplazamiento de los datos desde el principio del volcado |
//! | 16 | u64 | largo de los datos |
//! | 24 | u64 | dirección virtual de lo copiado (0 si no aplica) |
//!
//! La suma de verificación es FNV-1a de 64 bits con un pliegue final (`suma`),
//! la misma del registro persistente. El núcleo escribe la cabecera al final:
//! un volcado cortado a la mitad por un reinicio no valida.

/// Firma de la cabecera.
pub const FIRMA: u64 = u64::from_le_bytes(*b"NVKVOL01");
/// Versión del formato.
pub const VERSION: u32 = 1;
/// Tamaño de la cabecera.
pub const TAMANO_CABECERA: usize = 128;
/// Entradas de la tabla de secciones.
pub const MAX_SECCIONES: usize = 128;
/// Tamaño de una entrada de la tabla.
pub const TAMANO_SECCION: usize = 32;
/// Desplazamiento de los datos (cabecera y tabla completas).
pub const INICIO_DATOS: usize = TAMANO_CABECERA + MAX_SECCIONES * TAMANO_SECCION;
/// Desplazamiento del volcado dentro de la región persistente (el primer MiB
/// es del registro del núcleo).
pub const DESPLAZAMIENTO_EN_REGION: u64 = 1 << 20;

/// Causa del fallo.
pub mod causa {
    /// Excepción del procesador en modo núcleo (vector y código en la cabecera).
    pub const EXCEPCION: u32 = 1;
    /// `panic!` o aserción del núcleo.
    pub const PANICO: u32 = 2;
    /// Un candado no se obtuvo a tiempo.
    pub const BLOQUEO: u32 = 3;
    /// El vigilante vio una CPU trabada.
    pub const VIGILANTE: u32 = 4;
    /// Machine check fatal.
    pub const MACHINE_CHECK: u32 = 5;
    /// Una protección del núcleo vio memoria pisada (canario de pila roto).
    pub const PROTECCION: u32 = 6;
    /// Volcado de prueba armado a pedido (`SeguridadProbar`), sin fallo.
    pub const PRUEBA: u32 = 7;

    /// Nombre de la causa.
    pub fn nombre(c: u32) -> &'static str {
        match c {
            EXCEPCION => "excepción del procesador",
            PANICO => "pánico",
            BLOQUEO => "candado bloqueado",
            VIGILANTE => "CPU trabada (vigilante)",
            MACHINE_CHECK => "machine check",
            PROTECCION => "protección violada (canario)",
            PRUEBA => "volcado de prueba",
            _ => "desconocida",
        }
    }
}

/// Tipos de sección.
pub mod seccion {
    /// Texto UTF-8: la causa del fallo como la muestra la pantalla.
    pub const CAUSA: u32 = 1;
    /// `CpuVolcado` de una CPU (índice = CPU).
    pub const CPU: u32 = 2;
    /// Bytes de la pila de una CPU desde su rsp hacia arriba (índice = CPU).
    pub const PILA: u32 = 3;
    /// Una página de 4096 bytes involucrada en el fallo; índice: 0 la de cr2,
    /// 1 la de rip, 2 la de rsp.
    pub const PAGINA: u32 = 4;
    /// `CadenaTablas`: la caminata de las tablas de páginas de una dirección
    /// (mismo índice que `PAGINA`).
    pub const TABLAS: u32 = 5;
    /// Texto UTF-8: las últimas líneas del registro del núcleo.
    pub const REGISTRO: u32 = 6;
    /// Arreglo de `HiloVolcado`: todos los hilos que existían.
    pub const HILOS: u32 = 7;
    /// Arreglo de `EventoSeguridad` (`llamadas`): los últimos eventos de seguridad.
    pub const EVENTOS: u32 = 8;
    /// Memoria del núcleo copiada (dirección en la entrada): datos y BSS del
    /// núcleo, tanto como quepa.
    pub const MEMORIA_NUCLEO: u32 = 9;

    /// Nombre del tipo.
    pub fn nombre(t: u32) -> &'static str {
        match t {
            CAUSA => "causa",
            CPU => "cpu",
            PILA => "pila",
            PAGINA => "página",
            TABLAS => "tablas de páginas",
            REGISTRO => "registro",
            HILOS => "hilos",
            EVENTOS => "eventos de seguridad",
            MEMORIA_NUCLEO => "memoria del núcleo",
            _ => "desconocida",
        }
    }
}

/// Cabecera del volcado.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Cabecera {
    pub firma: u64,
    pub version: u32,
    pub tamano_cabecera: u32,
    pub tamano: u64,
    pub suma_datos: u64,
    pub suma_cabecera: u64,
    pub instante_ns: i64,
    pub tsc: u64,
    pub cpu_duena: u32,
    pub cantidad_secciones: u32,
    pub causa: u32,
    pub vector: u32,
    pub codigo_error: u64,
    pub rip: u64,
    pub cr2: u64,
    pub rsp: u64,
    pub cpus: u32,
    pub relleno: u32,
    pub reservado: [u64; 2],
}

/// Entrada de la tabla de secciones.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Seccion {
    pub tipo: u32,
    pub indice: u32,
    pub desplazamiento: u64,
    pub largo: u64,
    pub direccion: u64,
}

/// Origen de un `CpuVolcado`.
pub mod origen_cpu {
    /// La CPU dueña, con el marco completo de la excepción.
    pub const MARCO: u32 = 0;
    /// La CPU dueña, capturada en un pánico o un fallo sin marco (solo rip,
    /// rsp y rbp confiables).
    pub const CAPTURA: u32 = 1;
    /// Otra CPU detenida por la dueña (solo rip, rsp, rbp, cs y rflags).
    pub const DETENIDA: u32 = 2;
}

/// Nombres de `CpuVolcado::registros`, en orden.
pub const NOMBRES_REGISTROS: [&str; 22] = [
    "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "rsp", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15", "rip",
    "rflags", "cs", "ss", "vector", "codigo",
];

/// Índices de `CpuVolcado::registros`.
pub mod reg {
    pub const RAX: usize = 0;
    pub const RBX: usize = 1;
    pub const RCX: usize = 2;
    pub const RDX: usize = 3;
    pub const RSI: usize = 4;
    pub const RDI: usize = 5;
    pub const RBP: usize = 6;
    pub const RSP: usize = 7;
    pub const R8: usize = 8;
    pub const R15: usize = 15;
    pub const RIP: usize = 16;
    pub const RFLAGS: usize = 17;
    pub const CS: usize = 18;
    pub const SS: usize = 19;
    pub const VECTOR: usize = 20;
    pub const CODIGO: usize = 21;
}

/// Estado de una CPU (256 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CpuVolcado {
    pub indice: u32,
    /// `origen_cpu::*`.
    pub origen: u32,
    /// Por qué se detuvo (otras CPU): 1 IPI de parada, 2 NMI, 3 falló a la vez.
    pub razon: u32,
    /// 1 si los registros son confiables (la instantánea estaba completa).
    pub valida: u32,
    /// Ver `NOMBRES_REGISTROS`.
    pub registros: [u64; 22],
    pub cr0: u64,
    pub cr2: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
    /// Puntero de la pila sombra del núcleo (0 sin pila sombra).
    pub ssp: u64,
    pub gs_base: u64,
    pub reservado: u64,
}

impl CpuVolcado {
    pub const VACIA: CpuVolcado = CpuVolcado {
        indice: 0,
        origen: 0,
        razon: 0,
        valida: 0,
        registros: [0; 22],
        cr0: 0,
        cr2: 0,
        cr3: 0,
        cr4: 0,
        efer: 0,
        ssp: 0,
        gs_base: 0,
        reservado: 0,
    };
}

/// Caminata de las tablas de páginas de una dirección (48 bytes): la entrada
/// de cada nivel (0 si no se llegó) y en qué nivel terminó.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CadenaTablas {
    pub direccion: u64,
    /// PML4, PDPT, PD, PT.
    pub entradas: [u64; 4],
    /// Niveles recorridos (1..=4) y bit 8 si terminó en una hoja presente.
    pub niveles: u32,
    pub relleno: u32,
}

/// Un hilo que existía al fallar (64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HiloVolcado {
    pub id: u64,
    pub proceso: u64,
    /// Estado interno del planificador: 0 nuevo, 1 listo, 2 corriendo, 3 bloqueado, 4 muerto.
    pub estado: u32,
    /// Última CPU asignada.
    pub cpu: u32,
    /// `rsp` guardado en el núcleo (si no corría).
    pub rsp_nucleo: u64,
    /// Tope de su pila del núcleo.
    pub tope_pila: u64,
    /// Nombre del hilo (UTF-8, relleno con ceros).
    pub nombre: [u8; 24],
}

impl HiloVolcado {
    /// Nombre como texto (hasta el primer cero).
    pub fn nombre(&self) -> &str {
        let largo = self.nombre.iter().position(|&b| b == 0).unwrap_or(self.nombre.len());
        core::str::from_utf8(&self.nombre[..largo]).unwrap_or("?")
    }
}

const _: () = {
    assert!(core::mem::size_of::<Cabecera>() == TAMANO_CABECERA);
    assert!(core::mem::size_of::<Seccion>() == TAMANO_SECCION);
    assert!(core::mem::size_of::<CpuVolcado>() == 256);
    assert!(core::mem::size_of::<CadenaTablas>() == 48);
    assert!(core::mem::size_of::<HiloVolcado>() == 64);
};

/// Suma de verificación (FNV-1a de 64 bits con un pliegue final). Se puede
/// encadenar: `suma_continuar(suma_continuar(SUMA_INICIAL, a), b)` y al final
/// `suma_terminar`.
pub const SUMA_INICIAL: u64 = 0xcbf2_9ce4_8422_2325;

pub fn suma_continuar(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn suma_terminar(h: u64) -> u64 {
    h ^ (h >> 29)
}

/// Suma de verificación de `bytes`.
pub fn suma(bytes: &[u8]) -> u64 {
    suma_terminar(suma_continuar(SUMA_INICIAL, bytes))
}

/// Suma de la cabecera con `suma_cabecera` en 0.
pub fn suma_de_cabecera(c: &Cabecera) -> u64 {
    let mut copia = *c;
    copia.suma_cabecera = 0;
    // SEGURIDAD: `Cabecera` es `repr(C)` de enteros sin huecos (128 bytes).
    let bytes = unsafe { core::slice::from_raw_parts((&raw const copia).cast::<u8>(), TAMANO_CABECERA) };
    suma(bytes)
}

/// Por qué un volcado no valida.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalido {
    /// Menos bytes que la cabecera y la tabla.
    Corto,
    /// Firma o versión distintas: no hay volcado.
    SinFirma,
    /// La suma de la cabecera no coincide.
    Cabecera,
    /// El tamaño declarado no cabe en los bytes dados.
    Tamano,
    /// La suma de los datos no coincide.
    Datos,
    /// Una sección se sale del volcado o hay demasiadas.
    Seccion,
}

/// Lee un `T` de `bytes` en `desde` (sin exigir alineación).
fn leer<T: Copy>(bytes: &[u8], desde: usize) -> Option<T> {
    let fin = desde.checked_add(core::mem::size_of::<T>())?;
    if fin > bytes.len() {
        return None;
    }
    // SEGURIDAD: el rango está dentro de `bytes`; `read_unaligned` no exige
    // alineación y los `T` de este módulo son enteros (todo patrón vale).
    Some(unsafe { bytes.as_ptr().add(desde).cast::<T>().read_unaligned() })
}

/// Vista de un volcado validado.
#[derive(Clone, Copy)]
pub struct Volcado<'a> {
    bytes: &'a [u8],
    cabecera: Cabecera,
}

impl<'a> Volcado<'a> {
    /// Valida `bytes` (todo el volcado, o una región que lo contiene desde el
    /// principio) y devuelve su vista.
    pub fn analizar(bytes: &'a [u8]) -> Result<Volcado<'a>, Invalido> {
        let cabecera: Cabecera = leer(bytes, 0).ok_or(Invalido::Corto)?;
        if cabecera.firma != FIRMA || cabecera.version != VERSION || cabecera.tamano_cabecera as usize != TAMANO_CABECERA
        {
            return Err(Invalido::SinFirma);
        }
        if suma_de_cabecera(&cabecera) != cabecera.suma_cabecera {
            return Err(Invalido::Cabecera);
        }
        let tamano = usize::try_from(cabecera.tamano).map_err(|_| Invalido::Tamano)?;
        if tamano < INICIO_DATOS || tamano > bytes.len() {
            return Err(Invalido::Tamano);
        }
        if suma(&bytes[TAMANO_CABECERA..tamano]) != cabecera.suma_datos {
            return Err(Invalido::Datos);
        }
        if cabecera.cantidad_secciones as usize > MAX_SECCIONES {
            return Err(Invalido::Seccion);
        }
        let v = Volcado { bytes: &bytes[..tamano], cabecera };
        for s in v.secciones() {
            let fin = s.desplazamiento.checked_add(s.largo).ok_or(Invalido::Seccion)?;
            if s.desplazamiento < INICIO_DATOS as u64 || fin > tamano as u64 {
                return Err(Invalido::Seccion);
            }
        }
        Ok(v)
    }

    /// Solo la cabecera, sin validar los datos (para saber si hay algo).
    pub fn cabecera_de(bytes: &[u8]) -> Option<Cabecera> {
        let c: Cabecera = leer(bytes, 0)?;
        (c.firma == FIRMA && c.version == VERSION && suma_de_cabecera(&c) == c.suma_cabecera).then_some(c)
    }

    pub fn cabecera(&self) -> &Cabecera {
        &self.cabecera
    }

    /// Todos los bytes del volcado.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Las secciones, en el orden de la tabla.
    pub fn secciones(&self) -> impl Iterator<Item = Seccion> + 'a {
        let bytes = self.bytes;
        (0..self.cabecera.cantidad_secciones as usize)
            .filter_map(move |i| leer::<Seccion>(bytes, TAMANO_CABECERA + i * TAMANO_SECCION))
    }

    /// Datos de una sección (vacío si se sale: `analizar` ya lo comprobó).
    pub fn datos(&self, s: &Seccion) -> &'a [u8] {
        let desde = s.desplazamiento as usize;
        let hasta = desde.saturating_add(s.largo as usize);
        self.bytes.get(desde..hasta).unwrap_or(&[])
    }

    /// Primera sección de `tipo` con `indice`.
    pub fn buscar(&self, tipo: u32, indice: u32) -> Option<Seccion> {
        self.secciones().find(|s| s.tipo == tipo && s.indice == indice)
    }

    /// Texto de la sección de la causa.
    pub fn causa(&self) -> &'a str {
        self.buscar(seccion::CAUSA, 0).map_or("", |s| core::str::from_utf8(self.datos(&s)).unwrap_or("?"))
    }

    /// Estado de las CPU guardadas.
    pub fn cpus(&self) -> impl Iterator<Item = CpuVolcado> + 'a {
        let v = *self;
        self.secciones().filter(|s| s.tipo == seccion::CPU).filter_map(move |s| leer::<CpuVolcado>(v.datos(&s), 0))
    }

    /// Hilos guardados.
    pub fn hilos(&self) -> impl Iterator<Item = HiloVolcado> + 'a {
        let datos = self.buscar(seccion::HILOS, 0).map_or(&[][..], |s| self.datos(&s));
        (0..datos.len() / core::mem::size_of::<HiloVolcado>())
            .filter_map(move |i| leer::<HiloVolcado>(datos, i * core::mem::size_of::<HiloVolcado>()))
    }
}

/// Arma un volcado en un búfer: la tabla y los datos se agregan con
/// `agregar`, y `terminar` escribe la cabecera con sus sumas. Lo usa el
/// núcleo (en la región persistente y para el volcado de prueba).
pub struct Escritor<'a> {
    bytes: &'a mut [u8],
    secciones: usize,
    usado: usize,
}

impl<'a> Escritor<'a> {
    /// Empieza un volcado en `bytes`. `None` si no caben la cabecera y la tabla.
    /// Invalida enseguida la cabecera que hubiera.
    pub fn nuevo(bytes: &'a mut [u8]) -> Option<Escritor<'a>> {
        if bytes.len() < INICIO_DATOS + 4096 {
            return None;
        }
        bytes[..INICIO_DATOS].fill(0);
        Some(Escritor { bytes, secciones: 0, usado: INICIO_DATOS })
    }

    /// Bytes libres para datos.
    pub fn libre(&self) -> usize {
        self.bytes.len() - self.usado
    }

    /// Reserva una sección de hasta `largo` bytes y deja que `llenar` escriba
    /// en ella; `llenar` devuelve cuántos bytes usó. Devuelve los bytes que
    /// quedaron (0 si no hubo lugar en la tabla o en los datos).
    pub fn agregar(&mut self, tipo: u32, indice: u32, direccion: u64, largo: usize, llenar: impl FnOnce(&mut [u8]) -> usize) -> usize {
        if self.secciones >= MAX_SECCIONES {
            return 0;
        }
        let desde = (self.usado + 15) & !15;
        if desde >= self.bytes.len() {
            return 0;
        }
        let largo = largo.min(self.bytes.len() - desde);
        if largo == 0 {
            return 0;
        }
        let usado = llenar(&mut self.bytes[desde..desde + largo]).min(largo);
        if usado == 0 {
            return 0;
        }
        let entrada = Seccion { tipo, indice, desplazamiento: desde as u64, largo: usado as u64, direccion };
        let en = TAMANO_CABECERA + self.secciones * TAMANO_SECCION;
        // SEGURIDAD: `Seccion` es `repr(C)` de enteros (32 bytes) y la entrada
        // cabe en la tabla (`secciones < MAX_SECCIONES`).
        let crudo = unsafe { core::slice::from_raw_parts((&raw const entrada).cast::<u8>(), TAMANO_SECCION) };
        self.bytes[en..en + TAMANO_SECCION].copy_from_slice(crudo);
        self.secciones += 1;
        self.usado = desde + usado;
        usado
    }

    /// Agrega una sección con los bytes de `valor` (`repr(C)` de enteros).
    pub fn agregar_valor<T: Copy>(&mut self, tipo: u32, indice: u32, direccion: u64, valor: &T) -> usize {
        let tamano = core::mem::size_of::<T>();
        // SEGURIDAD: quien llama da tipos `repr(C)` de enteros sin huecos.
        let crudo = unsafe { core::slice::from_raw_parts(core::ptr::from_ref(valor).cast::<u8>(), tamano) };
        self.agregar(tipo, indice, direccion, tamano, |d| {
            d[..tamano].copy_from_slice(crudo);
            tamano
        })
    }

    /// Escribe la cabecera (con firma, tamaño, sumas y cantidad de secciones)
    /// a partir de `datos`. Devuelve el tamaño total del volcado.
    pub fn terminar(self, mut cabecera: Cabecera) -> usize {
        let tamano = self.usado;
        cabecera.firma = FIRMA;
        cabecera.version = VERSION;
        cabecera.tamano_cabecera = TAMANO_CABECERA as u32;
        cabecera.tamano = tamano as u64;
        cabecera.cantidad_secciones = self.secciones as u32;
        cabecera.suma_datos = suma(&self.bytes[TAMANO_CABECERA..tamano]);
        cabecera.suma_cabecera = suma_de_cabecera(&cabecera);
        // SEGURIDAD: `Cabecera` es `repr(C)` de enteros (128 bytes).
        let crudo = unsafe { core::slice::from_raw_parts((&raw const cabecera).cast::<u8>(), TAMANO_CABECERA) };
        self.bytes[..TAMANO_CABECERA].copy_from_slice(crudo);
        tamano
    }
}
