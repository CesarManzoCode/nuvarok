//! La conversación con el GSP: dos colas de páginas en memoria compartida, una
//! de cada lado, y los mensajes que van en ellas.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::espera;
use controlador::pci::dma::{Coherente, barrera, publicar, recoger};
use controlador::{Causa, Fallo};

use crate::base::Base;
use crate::datos::Datos;
use crate::falcon::{GSP, SEC2};

const PAGINA: usize = 0x1000;
const COLA: usize = 0x40000;
/// La primera página de cada cola es su cabecera.
const LUGARES: u32 = (COLA / PAGINA) as u32 - 1;
/// Páginas de la tabla con las direcciones de todo lo compartido.
const TABLA: usize = PAGINA;
const ORDENES: usize = TABLA;
const RESPUESTAS: usize = TABLA + COLA;
const PAGINAS: usize = 2 * COLA / PAGINA + 1;

/// En la cabecera de una cola: hasta dónde escribió su dueño, y hasta dónde
/// leyó este la cola del otro.
const ESCRITAS: usize = 0x10;
const LEIDAS: usize = 0x20;

/// La envoltura de la cola y la cabecera del mensaje.
const ENVOLTURA: usize = 0x30;
const CABECERA: usize = 0x20;
const MAXIMO: usize = 16 * PAGINA - ENVOLTURA - CABECERA;
const VERSION: u32 = 0x0300_0000;
const FIRMA: u32 = 0x4350_5256;

const PLAZO_US: u64 = 8_000_000;

pub mod funcion {
    pub const RESERVAR_MEMORIA: u32 = 4;
    pub const SOLTAR: u32 = 0x0a;
    pub const DESPEDIR: u32 = 0x2f;
    pub const INFORME: u32 = 0x41;
    pub const TABLAS_BAR: u32 = 0x46;
    pub const CONTINUA: u32 = 0x47;
    pub const SISTEMA: u32 = 0x48;
    pub const REGISTRO: u32 = 0x49;
    pub const CONTROL: u32 = 0x4c;
    pub const CREAR: u32 = 0x67;
}

pub mod evento {
    pub const LISTO: u32 = 0x1001;
    pub const SECUENCIA: u32 = 0x1002;
    pub const OBJETO: u32 = 0x1003;
    pub const CANAL_CAIDO: u32 = 0x1004;
    pub const FALLO_MMU: u32 = 0x1005;
    pub const ERROR: u32 = 0x1006;
    pub const TEXTO: u32 = 0x100c;
    pub const RECUPERAR: u32 = 0x1022;
}

/// Lo que el GSP mandó sin que se le preguntara.
pub struct Evento {
    pub cual: u32,
    pub datos: Datos,
}

pub struct Rpc {
    memoria: Coherente,
    secuencia: u32,
    pedidos: u32,
    pendientes: VecDeque<Evento>,
    /// Para las secuencias que el GSP pide correr mientras arranca.
    pub argumentos: u64,
    pub version_cargador: u32,
    /// Por qué se dejó de hablarle: después de esto nada se le manda.
    pub muerto: Option<String>,
}

impl Rpc {
    pub fn nuevo(b: &Base) -> Result<Rpc, Fallo> {
        let memoria = b.dma.coherente(TABLA + 2 * COLA)?;
        let mut r = Rpc { memoria, secuencia: 0, pedidos: 0, pendientes: VecDeque::new(), argumentos: 0, version_cargador: 0, muerto: None };
        r.preparar();
        Ok(r)
    }

    /// Deja las colas vacías, como para un arranque nuevo.
    pub fn preparar(&mut self) {
        let m = &self.memoria;
        m.poner_cero(0, TABLA + 2 * COLA);
        // La tabla se cuenta a sí misma.
        for n in 0..PAGINAS {
            m.escribir(n * 8, m.bus_en(n * PAGINA));
        }
        for (d, v) in [
            (0x04, COLA as u32),
            (0x08, PAGINA as u32),
            (0x0c, LUGARES),
            (0x14, 1),
            (0x18, LEIDAS as u32),
            (0x1c, PAGINA as u32),
        ] {
            m.escribir(ORDENES + d, v);
        }
        barrera();
        self.secuencia = 0;
        self.pedidos = 0;
        self.pendientes.clear();
        self.muerto = None;
    }

    /// Lo que el GSP necesita para encontrar las colas: dirección, páginas y
    /// dónde empieza cada una.
    pub fn lugar(&self) -> (u64, u32, u64, u64) {
        (self.memoria.bus(), PAGINAS as u32, ORDENES as u64, RESPUESTAS as u64)
    }

    /// Manda un mensaje entero, en los trozos que haga falta.
    pub fn mandar(&mut self, b: &Base, cual: u32, cuerpo: &[u8], numerado: bool) -> Result<(), Fallo> {
        if let Some(motivo) = &self.muerto {
            return Err(Fallo::nuevo(Causa::Ausente, format!("el GSP ya no atiende: {}", motivo)));
        }
        let mut trozos = cuerpo.chunks(MAXIMO);
        self.poner(b, cual, trozos.next().unwrap_or(&[]), numerado)?;
        for t in trozos {
            self.poner(b, funcion::CONTINUA, t, true)?;
        }
        Ok(())
    }

    fn poner(&mut self, b: &Base, cual: u32, cuerpo: &[u8], numerado: bool) -> Result<(), Fallo> {
        let largo = CABECERA + cuerpo.len();
        let mut m = Datos(vec![0; (ENVOLTURA + largo).next_multiple_of(PAGINA)]);
        let paginas = m.largo() / PAGINA;
        m.p32(0x24, self.secuencia);
        m.p32(0x28, paginas as u32);
        m.p32(ENVOLTURA, VERSION);
        m.p32(ENVOLTURA + 0x04, FIRMA);
        m.p32(ENVOLTURA + 0x08, largo as u32);
        m.p32(ENVOLTURA + 0x0c, cual);
        m.p32(ENVOLTURA + 0x10, u32::MAX);
        m.p32(ENVOLTURA + 0x14, u32::MAX);
        if numerado {
            m.p32(ENVOLTURA + 0x18, self.pedidos);
            self.pedidos = self.pedidos.wrapping_add(1);
        }
        m.poner(ENVOLTURA + CABECERA, cuerpo);
        self.secuencia = self.secuencia.wrapping_add(1);
        let suma = suma(&m.0);
        m.p32(0x20, suma);

        let mut escritas = self.memoria.leer32(ORDENES + ESCRITAS);
        for pagina in m.0.chunks(PAGINA) {
            let siguiente = (escritas + 1) % LUGARES;
            let hay = espera::hasta(PLAZO_US, || self.memoria.leer32(RESPUESTAS + LEIDAS) % LUGARES != siguiente);
            if !hay {
                return Err(self.sin_respuesta(b, &format!("lugar en la cola para el mensaje {:#x}", cual)));
            }
            self.memoria.copiar_a(ORDENES + PAGINA * (1 + escritas as usize), pagina);
            escritas = siguiente;
        }
        publicar();
        self.memoria.escribir(ORDENES + ESCRITAS, escritas);
        barrera();
        GSP.escribir(b, 0xc00, 0);
        Ok(())
    }

    /// Manda un pedido y espera su respuesta, de al menos `minimo` bytes.
    pub fn pedir(&mut self, b: &Base, cual: u32, cuerpo: &[u8], minimo: usize) -> Result<Datos, Fallo> {
        self.mandar(b, cual, cuerpo, true)?;
        self.esperar(b, cual, minimo)
    }

    /// Espera el mensaje `cual`; lo que llegue antes queda en `pendientes`.
    pub fn esperar(&mut self, b: &Base, cual: u32, minimo: usize) -> Result<Datos, Fallo> {
        loop {
            let hay = espera::hasta(PLAZO_US, || self.hay());
            if !hay {
                return Err(self.sin_respuesta(b, &format!("la respuesta {:#x}", cual)));
            }
            let (funcion, resultado, mut datos) = self.tomar(b, minimo)?;
            if funcion == cual {
                if resultado != 0 {
                    return Err(Fallo::nuevo(Causa::Rechazado, format!("el GSP rechazó el mensaje {:#x} con {}", cual, estado(resultado))));
                }
                if datos.largo() < minimo {
                    return Err(Fallo::protocolo(format!("el GSP contestó {:#x} bytes al mensaje {:#x} y tocaban {:#x}", datos.largo(), cual, minimo)));
                }
                return Ok(datos);
            }
            if funcion == evento::SECUENCIA {
                self.secuencia_cpu(b, &mut datos)?;
            } else {
                self.guardar(funcion, datos);
            }
        }
    }

    /// Recoge lo que haya llegado sin esperar nada.
    pub fn recoger(&mut self, b: &Base) -> Result<Vec<Evento>, Fallo> {
        while self.muerto.is_none() && self.hay() {
            let (funcion, _, mut datos) = self.tomar(b, 0)?;
            if funcion == evento::SECUENCIA {
                self.secuencia_cpu(b, &mut datos)?;
            } else {
                self.guardar(funcion, datos);
            }
        }
        Ok(self.pendientes.drain(..).collect())
    }

    fn guardar(&mut self, cual: u32, datos: Datos) {
        // Si nadie los recoge, los más viejos se pierden.
        if self.pendientes.len() >= 256 {
            self.pendientes.pop_front();
        }
        self.pendientes.push_back(Evento { cual, datos });
    }

    fn hay(&self) -> bool {
        self.memoria.leer32(RESPUESTAS + ESCRITAS) != self.memoria.leer32(ORDENES + LEIDAS)
    }

    fn sin_respuesta(&mut self, b: &Base, que: &str) -> Fallo {
        if b.ausente() {
            self.muerto = Some(String::from("la gráfica ya no está"));
            return Fallo::ausente(&format!("esperando {} del GSP", que));
        }
        let (uno, dos) = GSP.buzones(b);
        let motivo = format!(
            "no llegó {} en {} s (buzones {:#x} {:#x}, RISC-V {})",
            que,
            PLAZO_US / 1_000_000,
            uno,
            dos,
            if GSP.riscv_activo(b) { "activo" } else { "detenido" }
        );
        self.muerto = Some(motivo.clone());
        Fallo::nuevo(Causa::PlazoVencido, format!("el GSP: {}", motivo))
    }

    /// Saca un mensaje de la cola, con sus continuaciones si se espera uno de
    /// `minimo` bytes que no entra en uno solo.
    fn tomar(&mut self, b: &Base, minimo: usize) -> Result<(u32, u32, Datos), Fallo> {
        let (funcion, resultado, mut datos) = self.tomar_uno()?;
        if minimo > MAXIMO && datos.largo() == MAXIMO {
            while datos.largo() < minimo {
                if !espera::hasta(PLAZO_US, || self.hay()) {
                    return Err(self.sin_respuesta(b, "el resto de un mensaje largo"));
                }
                let (otra, _, resto) = self.tomar_uno()?;
                if otra != funcion::CONTINUA || resto.largo() == 0 {
                    return Err(Fallo::protocolo(format!("el GSP cortó un mensaje largo con {:#x}", otra)));
                }
                datos.0.extend_from_slice(&resto.0);
            }
        }
        Ok((funcion, resultado, datos))
    }

    fn tomar_uno(&mut self) -> Result<(u32, u32, Datos), Fallo> {
        let escritas = self.memoria.leer32(RESPUESTAS + ESCRITAS);
        let leidas = self.memoria.leer32(ORDENES + LEIDAS);
        recoger();
        if escritas >= LUGARES || leidas >= LUGARES {
            return Err(Fallo::protocolo(format!("el GSP dice haber escrito hasta la página {} de {}", escritas, LUGARES)));
        }
        let llegadas = ((escritas + LUGARES - leidas) % LUGARES) as usize;
        let lugar = |n: usize| RESPUESTAS + PAGINA * (1 + (leidas as usize + n) % LUGARES as usize);
        let largo = self.memoria.leer32(lugar(0) + ENVOLTURA + 8) as usize;
        let paginas = largo.saturating_add(ENVOLTURA).div_ceil(PAGINA);
        if largo < CABECERA || paginas > llegadas {
            // Sin saber dónde termina este no se puede llegar al que sigue.
            let motivo = format!("un mensaje de {:#x} bytes con {} páginas en la cola", largo, llegadas);
            self.muerto = Some(motivo.clone());
            return Err(Fallo::protocolo(format!("el GSP mandó {}", motivo)));
        }
        let mut m = Datos(vec![0; paginas * PAGINA]);
        for (n, pagina) in m.0.chunks_mut(PAGINA).enumerate() {
            self.memoria.copiar_de(lugar(n), pagina);
        }
        barrera();
        self.memoria.escribir(ORDENES + LEIDAS, (leidas + paginas as u32) % LUGARES);
        let (funcion, resultado) = (m.n32(ENVOLTURA + 0x0c), m.n32(ENVOLTURA + 0x10));
        if m.n32(ENVOLTURA + 4) != FIRMA {
            return Err(Fallo::protocolo(format!("un mensaje del GSP sin firma ({:#x})", m.n32(ENVOLTURA + 4))));
        }
        m.0.truncate(ENVOLTURA + largo);
        m.0.drain(..ENVOLTURA + CABECERA);
        Ok((funcion, resultado, m))
    }

    /// Lo que el GSP no puede hacer mientras se reinicia a sí mismo.
    fn secuencia_cpu(&mut self, b: &Base, d: &mut Datos) -> Result<(), Fallo> {
        const PASOS: usize = 0x28;
        if d.largo() < PASOS {
            return Err(Fallo::protocolo("una secuencia del GSP sin cabecera"));
        }
        let palabras: Vec<u32> = d.0[PASOS..].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let cuantas = d.n32(4) as usize;
        let mut pasos = palabras
            .get(..cuantas)
            .ok_or_else(|| Fallo::protocolo(format!("una secuencia del GSP de {} palabras trae {}", cuantas, palabras.len())))?;
        while let [orden, resto @ ..] = pasos {
            let lleva = match orden {
                0 | 4 => 2,
                1 => 3,
                2 => 5,
                3 => 1,
                5..=8 => 0,
                otra => return Err(Fallo::protocolo(format!("el GSP pide el paso {} desconocido", otra))),
            };
            if resto.len() < lleva {
                return Err(Fallo::protocolo("una secuencia del GSP cortada"));
            }
            let (p, sigue) = resto.split_at(lleva);
            pasos = sigue;
            let registro = || -> Result<usize, Fallo> {
                let r = p[0] as usize;
                if r % 4 != 0 || r + 4 > b.r.largo() {
                    return Err(Fallo::protocolo(format!("el GSP pide el registro {:#x}", r)));
                }
                Ok(r)
            };
            match orden {
                0 => b.r.escribir32(registro()?, p[1]),
                1 => b.r.cambiar32(registro()?, p[1], p[2]),
                2 => {
                    let r = registro()?;
                    let plazo = if p[3] == 0 { 4_000_000 } else { u64::from(p[3]) };
                    // Si vence, el GSP lo nota solo: se sigue como manda la secuencia.
                    let _ = espera::hasta(plazo, || b.r.leer32(r) & p[1] == p[2]);
                }
                3 => espera::pausa_us(u64::from(p[0])),
                4 => {
                    let v = b.r.leer32(registro()?);
                    let n = p[1] as usize;
                    if n >= 8 {
                        return Err(Fallo::protocolo(format!("el GSP pide guardar en el lugar {}", n)));
                    }
                    d.p32(8 + n * 4, v);
                }
                5 => {
                    GSP.reiniciar(b)?;
                    GSP.cambiar(b, 0x624, 0x80, 0x80);
                    GSP.escribir(b, 0x10c, 0);
                }
                6 => GSP.arrancar(b),
                7 => {
                    let _ = espera::hasta(2_000_000, || GSP.leer(b, 0x100) & 0x10 != 0);
                }
                _ => {
                    GSP.a_riscv(b)?;
                    GSP.fijar_buzones(b, self.argumentos);
                    SEC2.arrancar(b);
                    espera::bits("que el SEC2 devuelva el control del GSP", 2_000_000, 0x0400_0000, 0x0400_0000, || b.r.leer32(0x11_80f8))?;
                    let (uno, _) = SEC2.buzones(b);
                    if uno != 0 {
                        return Err(Fallo::nuevo(Causa::Rechazado, format!("el SEC2 no volvió a arrancar el GSP: {:#x}", uno)));
                    }
                    self.despertar(b)?;
                }
            }
        }
        Ok(())
    }

    /// Le dice al RISC-V qué cargador corre y comprueba que esté andando.
    pub fn despertar(&self, b: &Base) -> Result<(), Fallo> {
        GSP.escribir(b, 0x80, self.version_cargador);
        if !GSP.riscv_activo(b) {
            let (uno, dos) = GSP.buzones(b);
            return Err(Fallo::protocolo(format!("el RISC-V del GSP no arrancó (buzones {:#x} {:#x})", uno, dos)));
        }
        Ok(())
    }
}

/// La suma del mensaje: el XOR de sus palabras de 64 bits, doblado.
fn suma(d: &[u8]) -> u32 {
    let mut s = 0u64;
    for c in d.chunks_exact(8) {
        s ^= u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
    }
    (s >> 32) as u32 ^ s as u32
}

/// El nombre de un estado del RM, para los fallos.
pub fn estado(v: u32) -> String {
    let nombre = match v {
        0x00 => "bien",
        0x0f => "la gráfica ya no está en el bus",
        0x1a => "faltan recursos",
        0x1b => "sin permiso",
        0x1f => "argumento inválido",
        0x22 => "clase inválida",
        0x33 => "objeto inválido",
        0x36 => "objeto padre inválido",
        0x3a => "estructura de parámetros inválida",
        0x3b => "parámetro inválido",
        0x40 => "estado inválido",
        0x51 => "sin memoria",
        0x55 => "todavía no está listo",
        0x56 => "no soportado",
        0x57 => "objeto no encontrado",
        0x65 => "plazo vencido",
        0x66 => "plazo vencido, reintentar",
        _ => "",
    };
    if nombre.is_empty() { format!("el estado {:#x}", v) } else { format!("el estado {:#x} ({})", v, nombre) }
}
