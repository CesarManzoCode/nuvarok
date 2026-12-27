//! El movimiento de audio por puntos isócronos: la cola en el formato del
//! servicio, las transferencias en vuelo y el ritmo (nominal, por
//! retroalimentación explícita o implícita).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use controlador::avisos::Avisos;
use controlador::buses::usb::{AparatoUsb, Terminada, Transferencia};
use controlador::familias::sonido::{Formato, Posicion, Sentido};
use controlador::{Causa, Fallo};

use crate::formato;
use crate::modelo::{Alt, Punto};

/// Transferencias de datos en vuelo y lo que dura cada una.
const EN_VUELO: usize = 5;
const MS_POR_TRANSFERENCIA: u32 = 4;
/// Lo que cabe sin mandar (en salida) o sin recoger (en captura).
const COLA_MS: u64 = 200;
/// Lecturas de retroalimentación en vuelo.
const RETRO_EN_VUELO: usize = 2;
/// Fallos seguidos antes de volver a empezar, y veces que se vuelve a empezar.
const MAX_ERRORES: u32 = 8;
const MAX_REINICIOS: u32 = 3;
/// Cuentas de cuadros que se guardan de la captura que marca el ritmo.
const MAX_RITMOS: usize = 128;

/// Con qué se le habla al aparato desde un flujo.
pub struct Bus<'a> {
    pub aparato: &'a dyn AparatoUsb,
    pub avisos: &'a Avisos,
    pub aviso: u32,
}

struct Vuelo {
    id: u64,
    /// Bytes del servicio que representa.
    bytes: u64,
}

pub struct Flujo {
    pub id: u32,
    pub sentido: Sentido,
    pub alt: Alt,
    pub formato: Formato,
    /// Cuadros por segundo de verdad en el cable.
    pub hz: u32,
    cola: VecDeque<u8>,
    capacidad: usize,
    pub corriendo: bool,
    pub en_espera: bool,
    vuelos: VecDeque<Vuelo>,
    retro: Vec<u64>,
    reproducidos: u64,
    escritos: u64,
    pisados: u64,
    vacios: u64,
    seco: bool,
    /// Cuadros por paquete en 16.16, el nominal y el que se usa.
    nominal: u32,
    ritmo: u32,
    acumulado: u32,
    /// Cuadros por paquete que llegaron por la captura que marca el ritmo.
    ritmos: VecDeque<u32>,
    pub implicito: bool,
    /// Los cuadros de cada paquete recibido, para quien siga este ritmo.
    cuentas: Vec<u32>,
    errores: u32,
    reinicios: u32,
    pub averia: Option<Fallo>,
}

impl Flujo {
    pub fn nuevo(id: u32, sentido: Sentido, alt: Alt, formato: Formato) -> Flujo {
        let cuadro = formato.bytes_cuadro().max(1);
        let capacidad = (u64::from(formato.frecuencia) * COLA_MS / 1000) as usize * cuadro;
        let nominal = ((u64::from(formato.frecuencia) << 16) / u64::from(alt.datos.por_segundo.max(1))) as u32;
        Flujo {
            id,
            sentido,
            alt,
            hz: formato.frecuencia,
            formato,
            cola: VecDeque::new(),
            capacidad,
            corriendo: false,
            en_espera: false,
            vuelos: VecDeque::new(),
            retro: Vec::new(),
            reproducidos: 0,
            escritos: 0,
            pisados: 0,
            vacios: 0,
            seco: false,
            nominal,
            ritmo: nominal,
            acumulado: 0,
            ritmos: VecDeque::new(),
            implicito: false,
            cuentas: Vec::new(),
            errores: 0,
            reinicios: 0,
            averia: None,
        }
    }

    fn cuadro_servicio(&self) -> usize {
        self.formato.bytes_cuadro().max(1)
    }

    fn paquetes(&self) -> usize {
        (self.alt.datos.por_segundo * MS_POR_TRANSFERENCIA / 1000).clamp(1, 32) as usize
    }

    /// Los microsegundos que hay en camino hacia el aparato.
    pub fn latencia_us(&self) -> u32 {
        (EN_VUELO * self.paquetes()) as u32 * (1_000_000 / self.alt.datos.por_segundo.max(1))
    }

    fn max_cuadros(&self) -> u32 {
        (self.alt.datos.max / self.alt.cuadro().max(1)) as u32
    }

    fn cuadros_de_paquete(&mut self) -> u32 {
        let n = match self.ritmos.pop_front() {
            Some(n) if self.implicito => n,
            _ => {
                self.acumulado = self.acumulado.saturating_add(self.ritmo);
                let n = self.acumulado >> 16;
                self.acumulado &= 0xffff;
                n
            }
        };
        n.min(self.max_cuadros())
    }

    /// Una transferencia de salida con lo que haya en la cola, completada con
    /// silencio.
    fn llenar(&mut self) -> (Vec<u8>, Vec<u32>, u64) {
        let cuadro = self.cuadro_servicio();
        let n = self.paquetes();
        let mut datos = Vec::new();
        let mut largos = Vec::with_capacity(n);
        let mut bytes = 0u64;
        let mut tanda = Vec::new();
        for _ in 0..n {
            let cuadros = self.cuadros_de_paquete() as usize;
            let pedidos = cuadros * cuadro;
            let hay = pedidos.min(self.cola.len() / cuadro * cuadro);
            tanda.clear();
            tanda.extend(self.cola.drain(..hay));
            if hay < pedidos {
                let silencio = if self.formato.bits == 8 { 0x80 } else { 0 };
                tanda.resize(pedidos, silencio);
                self.escritos = self.escritos.saturating_add((pedidos - hay) as u64);
                if !self.seco {
                    self.seco = true;
                    self.vacios = self.vacios.saturating_add(1);
                }
            } else if hay > 0 {
                self.seco = false;
            }
            let antes = datos.len();
            formato::al_cable(self.formato.bits, self.alt.muestra, &tanda, &mut datos);
            largos.push((datos.len() - antes) as u32);
            bytes += pedidos as u64;
        }
        (datos, largos, bytes)
    }

    fn encolar_datos(&mut self, bus: &Bus<'_>) -> Result<(), Fallo> {
        let (que, bytes) = if self.sentido == Sentido::Salida {
            let (datos, largos, bytes) = self.llenar();
            (Transferencia::EscribirIsocrona(datos, largos), bytes)
        } else {
            (Transferencia::LeerIsocrona(alloc::vec![self.alt.datos.max as u32; self.paquetes()]), 0)
        };
        let id = bus.aparato.encolar(self.alt.datos.direccion, que, bus.avisos, bus.aviso)?;
        self.vuelos.push_back(Vuelo { id, bytes });
        Ok(())
    }

    fn encolar_retro(&mut self, bus: &Bus<'_>, punto: Punto) -> Result<(), Fallo> {
        let largo = punto.max.clamp(3, 64) as u32;
        let id = bus.aparato.encolar(punto.direccion, Transferencia::LeerIsocrona(Vec::from([largo])), bus.avisos, bus.aviso)?;
        self.retro.push(id);
        Ok(())
    }

    /// Completa lo que debe estar en vuelo.
    fn rellenar(&mut self, bus: &Bus<'_>) {
        while self.corriendo && !self.en_espera && self.averia.is_none() && self.vuelos.len() < EN_VUELO {
            if let Err(f) = self.encolar_datos(bus) {
                self.averia = Some(f.en("encolar audio"));
            }
        }
        // La retroalimentación explícita es del sentido contrario al de los datos.
        let Some(punto) = self.alt.retro.filter(|_| self.sentido == Sentido::Salida && !self.implicito) else { return };
        while self.corriendo && !self.en_espera && self.averia.is_none() && self.retro.len() < RETRO_EN_VUELO {
            if let Err(f) = self.encolar_retro(bus, punto) {
                // Sin ella se sigue al ritmo nominal.
                if f.causa == Causa::Ausente {
                    self.averia = Some(f);
                }
                break;
            }
        }
    }

    pub fn iniciar(&mut self, bus: &Bus<'_>) -> Result<(), Fallo> {
        if self.corriendo {
            return Ok(());
        }
        self.corriendo = true;
        self.ritmo = self.nominal;
        self.acumulado = 0;
        self.errores = 0;
        self.rellenar(bus);
        match &self.averia {
            Some(f) => Err(f.clone()),
            None => Ok(()),
        }
    }

    /// Cancela lo que hay en vuelo y devuelve los identificadores que faltan
    /// por recoger.
    pub fn detener(&mut self, aparato: &dyn AparatoUsb) -> Vec<u64> {
        self.corriendo = false;
        let mut sueltos = Vec::new();
        if !self.vuelos.is_empty() {
            // Si falla, el aparato ya no está: se recogen igual.
            let _ = aparato.cancelar(self.alt.datos.direccion);
        }
        if let Some(p) = self.alt.retro
            && !self.retro.is_empty()
        {
            let _ = aparato.cancelar(p.direccion);
        }
        for v in self.vuelos.drain(..) {
            // Lo que no llegó a salir se da por reproducido: no vuelve.
            self.reproducidos = self.reproducidos.saturating_add(v.bytes);
            sueltos.push(v.id);
        }
        sueltos.append(&mut self.retro);
        sueltos.retain(|&id| matches!(aparato.recoger(id), Err(f) if f.causa == Causa::Lleno));
        sueltos
    }

    fn retroalimentar(&mut self, t: &Terminada) {
        let Some(p) = t.paquetes.first().filter(|p| p.bien && p.largo >= 3) else { return };
        let desde = p.desplazamiento as usize;
        let Some(b) = t.datos.get(desde..desde.saturating_add(p.largo.min(4) as usize)) else { return };
        let v = b.iter().enumerate().fold(0u32, |a, (k, &x)| a | u32::from(x) << (8 * k));
        // Completa: 10.14 cuadros por trama; alta: 16.16 por microtrama. Un
        // paquete de datos puede abarcar varias.
        let completa = b.len() == 3;
        let base: u32 = if completa { 1000 } else { 8000 };
        let por_paquete = (base / self.alt.datos.por_segundo.max(1)).max(1);
        let mut q = u64::from(v) * if completa { 4 } else { 1 } * u64::from(por_paquete);
        let nominal = u64::from(self.nominal);
        if q == 0 || nominal == 0 {
            return;
        }
        // Algunos la dan corrida de bits: se acomoda a la escala del nominal.
        while q < nominal - nominal / 4 {
            q <<= 1;
        }
        while q > nominal + nominal / 4 {
            q >>= 1;
        }
        if q.abs_diff(nominal) <= nominal / 8 {
            self.ritmo = q as u32;
        }
    }

    fn recibir(&mut self, t: &Terminada) {
        let cuadro = self.alt.cuadro().max(1);
        let mut bien = false;
        let mut tanda = Vec::new();
        for p in t.paquetes.iter().filter(|p| p.bien) {
            bien = true;
            let desde = p.desplazamiento as usize;
            let largo = p.largo as usize / cuadro * cuadro;
            let Some(b) = t.datos.get(desde..desde.saturating_add(largo)) else { continue };
            if self.cuentas.len() < MAX_RITMOS {
                self.cuentas.push((largo / cuadro) as u32);
            }
            formato::del_cable(self.alt.muestra, self.formato.bits, b, &mut tanda);
        }
        if bien {
            self.errores = 0;
        }
        self.reproducidos = self.reproducidos.saturating_add(tanda.len() as u64);
        self.escritos = self.reproducidos;
        self.cola.extend(tanda);
        let sobra = self.cola.len().saturating_sub(self.capacidad);
        if sobra > 0 {
            let cuadro = self.cuadro_servicio();
            let tirar = sobra.div_ceil(cuadro) * cuadro;
            self.cola.drain(..tirar.min(self.cola.len()));
            self.pisados = self.pisados.saturating_add(tirar as u64);
        }
    }

    fn fallo(&mut self, f: Fallo, punto: u8, bus: &Bus<'_>) {
        match f.causa {
            Causa::Suspendido => return,
            Causa::Ausente => {
                self.averia = Some(f);
                return;
            }
            Causa::Rechazado => {
                if let Err(e) = bus.aparato.despejar(punto) {
                    self.averia = Some(e.en("despejar el punto de audio"));
                }
            }
            _ => {}
        }
        self.errores += 1;
        if self.errores > MAX_ERRORES {
            self.errores = 0;
            self.reinicios += 1;
            if self.reinicios > MAX_REINICIOS {
                self.averia = Some(f.en("el flujo de audio falla una y otra vez"));
            }
        }
    }

    /// Recoge lo terminado y vuelve a encolar. Devuelve si hubo algo.
    pub fn cosechar(&mut self, bus: &Bus<'_>) -> bool {
        let mut hubo = false;
        while let Some(v) = self.vuelos.front() {
            let r = bus.aparato.recoger(v.id);
            if matches!(&r, Err(f) if f.causa == Causa::Lleno) {
                break;
            }
            let Some(v) = self.vuelos.pop_front() else { break };
            hubo = true;
            if self.sentido == Sentido::Salida {
                self.reproducidos = self.reproducidos.saturating_add(v.bytes);
            }
            match r {
                Ok(t) if self.sentido == Sentido::Entrada => self.recibir(&t),
                Ok(t) => {
                    if t.paquetes.iter().any(|p| p.bien) {
                        self.errores = 0;
                    } else {
                        self.fallo(Fallo::protocolo("ningún paquete de audio salió bien"), self.alt.datos.direccion, bus);
                    }
                }
                Err(f) => self.fallo(f, self.alt.datos.direccion, bus),
            }
        }
        let mut k = 0;
        while k < self.retro.len() {
            let r = bus.aparato.recoger(self.retro[k]);
            match r {
                Err(f) if f.causa == Causa::Lleno => k += 1,
                r => {
                    self.retro.remove(k);
                    match r {
                        Ok(t) => self.retroalimentar(&t),
                        Err(f) if f.causa == Causa::Rechazado => {
                            if let Some(p) = self.alt.retro {
                                let _ = bus.aparato.despejar(p.direccion);
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        self.rellenar(bus);
        hubo
    }

    /// Los cuadros por paquete recibidos desde la última vez.
    pub fn tomar_cuentas(&mut self) -> Vec<u32> {
        core::mem::take(&mut self.cuentas)
    }

    /// Las cuentas de la captura que marca el ritmo (`por_segundo` suyo).
    pub fn seguir(&mut self, cuentas: &[u32], por_segundo: u32) {
        if por_segundo != self.alt.datos.por_segundo {
            return;
        }
        self.ritmos.extend(cuentas.iter().copied());
        while self.ritmos.len() > MAX_RITMOS / 2 {
            self.ritmos.pop_front();
        }
    }

    pub fn escribir(&mut self, datos: &[u8]) -> usize {
        let cuadro = self.cuadro_servicio();
        let libres = self.capacidad.saturating_sub(self.cola.len());
        let n = datos.len().min(libres) / cuadro * cuadro;
        self.cola.extend(datos.iter().take(n).copied());
        self.escritos = self.escritos.saturating_add(n as u64);
        n
    }

    pub fn leer(&mut self, destino: &mut Vec<u8>) -> u64 {
        let cuadro = self.cuadro_servicio();
        let n = self.cola.len() / cuadro * cuadro;
        destino.extend(self.cola.drain(..n));
        core::mem::take(&mut self.pisados)
    }

    pub fn posicion(&self) -> Posicion {
        let cuadro = self.cuadro_servicio();
        Posicion {
            reproducidos: self.reproducidos,
            escritos: self.escritos,
            libres: self.capacidad.saturating_sub(self.cola.len()) / cuadro * cuadro,
            corriendo: self.corriendo,
            en_espera: self.en_espera,
            vacios: self.vacios,
        }
    }
}
