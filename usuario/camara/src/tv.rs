//! Los sintonizadores: quién tiene sintonizado cada uno, las tablas de su
//! múltiplex y el reparto del transporte a cada programa según lo que pidió.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::Fallo;
use controlador::familias::camara::{EstadoSenal, InfoFrontal, Parametros, Sintonizador};
use nv::canal::Buzon;
use nv::tiempo::monotonico;
use nv::{Canal, Error};

use crate::camaras::{Equipo, Negado, equipo};
use crate::protocolo::suceso;
use crate::servicio::mensaje;
use crate::ts::{Cortador, PAQUETE, Pids, Programa, Tabla, pid_de};

/// Lo que se espera a que un múltiplex entregue sus tablas, y lo que sigue
/// emitiendo sin nadie que escuche.
const ESPERA_TABLAS: i64 = 10_000_000_000;
/// Escuchas a la vez como mucho.
const MAX_ESCUCHAS: usize = 32;
/// Los paquetes de un mensaje: caben en el canal con la cabecera del suceso.
const POR_MENSAJE: usize = 300 * PAQUETE;

struct Frontal {
    numero: u32,
    equipo: u32,
    local: u8,
    info: InfoFrontal,
    sintonizado: Option<Parametros>,
    /// Quién lo sintonizó: mientras escuche, nadie más lo cambia.
    conexion: u64,
    cortador: Cortador,
    tabla: Tabla,
    emitiendo: bool,
    desde: i64,
    /// Los identificadores que se le pidieron al aparato la última vez.
    filtro: Option<Vec<u16>>,
    bytes: u64,
}

enum Quiere {
    Todo,
    Programa(u16),
    Lista(Pids),
}

struct Escucha {
    id: u32,
    conexion: u64,
    programa: String,
    frontal: u32,
    quiere: Quiere,
    buzon: Buzon,
    pendiente: Vec<u8>,
    perdidos: u64,
}

#[derive(Default)]
pub struct Television {
    frontales: Vec<Frontal>,
    escuchas: Vec<Escucha>,
    siguiente_frontal: u32,
    siguiente_escucha: u32,
}

/// El sintonizador de un equipo.
fn sintonizador(equipos: &mut [Equipo], id: u32) -> Result<&mut dyn Sintonizador, Negado> {
    equipo(equipos, id)
        .and_then(|c| c.sintonizador())
        .ok_or_else(|| Negado::nuevo(Error::NoEncontrado, "el sintonizador ya no está"))
}

/// Los números de escucha no pisan los de los flujos de cámara.
pub const MARCA_TV: u32 = 1 << 31;

impl Television {
    pub fn informes(&self) -> Vec<(u32, InfoFrontal)> {
        self.frontales.iter().map(|f| (f.numero, f.info.clone())).collect()
    }

    fn indice(&self, numero: u32) -> Result<usize, Negado> {
        self.frontales
            .iter()
            .position(|f| f.numero == numero)
            .ok_or_else(|| Negado::nuevo(Error::NoEncontrado, format!("el frontal {} ya no está", numero)))
    }

    pub fn describir(&self) -> String {
        let mut t = String::new();
        for f in &self.frontales {
            t.push_str(&format!(
                "frontal {}: {} (equipo {}), {}, {} bytes, {} resincronías, {} programas\n",
                f.numero,
                f.info.nombre,
                f.equipo,
                f.sintonizado.as_ref().map_or_else(|| String::from("sin sintonizar"), |p| format!("{:?} {} Hz", p.sistema, p.frecuencia_hz)),
                f.bytes,
                f.cortador.perdidas,
                f.tabla.programas.len()
            ));
        }
        for e in &self.escuchas {
            t.push_str(&format!("escucha {} de «{}»: frontal {}, {} mensajes perdidos\n", e.id & !MARCA_TV, e.programa, e.frontal, e.perdidos));
        }
        t
    }

    /// Rehace la lista con los equipos que hay. `true` si cambió.
    pub fn recomponer(&mut self, equipos: &mut [Equipo]) -> bool {
        let mut hay = Vec::new();
        for e in equipos.iter_mut() {
            if let Some(s) = e.controlador.sintonizador() {
                for (local, info) in s.frontales().into_iter().enumerate().take(16) {
                    hay.push((e.id, local as u8, info));
                }
            }
        }
        let mut cambio = false;
        let mut idos = Vec::new();
        self.frontales.retain(|f| {
            let sigue = hay.iter().any(|(e, l, _)| *e == f.equipo && *l == f.local);
            if !sigue {
                idos.push(f.numero);
            }
            sigue
        });
        for numero in idos {
            cambio = true;
            self.fallar(numero, "el sintonizador se retiró");
        }
        for (id, local, info) in hay {
            if self.frontales.iter().any(|f| f.equipo == id && f.local == local) {
                continue;
            }
            cambio = true;
            self.frontales.push(Frontal {
                numero: self.siguiente_frontal,
                equipo: id,
                local,
                info,
                sintonizado: None,
                conexion: 0,
                cortador: Cortador::default(),
                tabla: Tabla::nueva(),
                emitiendo: false,
                desde: 0,
                filtro: None,
                bytes: 0,
            });
            self.siguiente_frontal = self.siguiente_frontal.wrapping_add(1);
        }
        cambio
    }

    fn fallar(&mut self, numero: u32, texto: &str) {
        self.escuchas.retain_mut(|e| {
            if e.frontal != numero {
                return true;
            }
            let _ = e.buzon.enviar(&mensaje(suceso::FALLO, e.id, 0, 0, 0, texto.as_bytes()));
            false
        });
    }

    fn emitir(&mut self, equipos: &mut [Equipo], i: usize) -> Result<(), Negado> {
        let f = &mut self.frontales[i];
        f.desde = monotonico();
        if !f.emitiendo {
            let s = sintonizador(equipos, f.equipo)?;
            f.cortador.vaciar();
            s.empezar_ts(f.local)?;
            f.emitiendo = true;
        }
        Ok(())
    }

    fn callar(&mut self, equipos: &mut [Equipo], i: usize) {
        let f = &mut self.frontales[i];
        if f.emitiendo {
            f.emitiendo = false;
            if let Ok(s) = sintonizador(equipos, f.equipo) {
                s.parar_ts(f.local);
            }
        }
    }

    pub fn sintonizar(&mut self, equipos: &mut [Equipo], conexion: u64, numero: u32, p: Parametros) -> Result<(), Negado> {
        let i = self.indice(numero)?;
        let f = &self.frontales[i];
        if !f.info.sistemas.contains(&p.sistema) {
            return Err(Negado::nuevo(Error::NoSoportado, format!("{} no recibe {:?}", f.info.nombre, p.sistema)));
        }
        let fuera = f.info.frecuencia_max_hz != 0 && (p.frecuencia_hz < f.info.frecuencia_min_hz || p.frecuencia_hz > f.info.frecuencia_max_hz);
        if fuera {
            return Err(Negado::nuevo(Error::FueraDeRango, format!("{} Hz está fuera de lo que sintoniza {}", p.frecuencia_hz, f.info.nombre)));
        }
        let otro_escucha = self.escuchas.iter().any(|e| e.frontal == numero && e.conexion != conexion);
        if otro_escucha && f.sintonizado.as_ref() != Some(&p) {
            return Err(Negado::nuevo(Error::Ocupado, "otro programa está viendo otro canal en ese sintonizador"));
        }
        if f.sintonizado.as_ref() == Some(&p) && f.emitiendo {
            return Ok(());
        }
        self.callar(equipos, i);
        let f = &mut self.frontales[i];
        f.sintonizado = None;
        f.tabla = Tabla::nueva();
        f.filtro = None;
        f.conexion = conexion;
        sintonizador(equipos, f.equipo)?.sintonizar(f.local, &p)?;
        f.sintonizado = Some(p);
        self.filtrar(equipos, i);
        self.emitir(equipos, i)
    }

    pub fn senal(&mut self, equipos: &mut [Equipo], numero: u32) -> Result<EstadoSenal, Negado> {
        let i = self.indice(numero)?;
        let f = &self.frontales[i];
        Ok(sintonizador(equipos, f.equipo)?.estado(f.local)?)
    }

    /// Los programas del múltiplex. Con `DebeEsperar`, faltan tablas por llegar.
    pub fn programas(&mut self, equipos: &mut [Equipo], numero: u32) -> Result<Vec<Programa>, Negado> {
        let i = self.indice(numero)?;
        let f = &self.frontales[i];
        if f.sintonizado.is_none() {
            return Err(Negado::nuevo(Error::EstadoIncorrecto, "el sintonizador no está sintonizado"));
        }
        let completa = f.tabla.completa() && f.tabla.programas.iter().all(|p| !p.nombre.is_empty());
        let vencida = f.emitiendo && monotonico().saturating_sub(f.desde) >= ESPERA_TABLAS;
        if completa || vencida {
            if f.tabla.programas.is_empty() {
                return Err(Negado::nuevo(
                    Error::NoEncontrado,
                    format!("no llegó ninguna tabla del múltiplex ({} bytes recibidos)", f.bytes),
                ));
            }
            return Ok(f.tabla.programas.clone());
        }
        if !f.emitiendo {
            self.emitir(equipos, i)?;
        }
        Err(Negado::nuevo(Error::DebeEsperar, "todavía se juntan las tablas del múltiplex"))
    }

    pub fn abrir(
        &mut self,
        equipos: &mut [Equipo],
        conexion: u64,
        programa: &str,
        numero: u32,
        programa_tv: u16,
        pids: &[u16],
        canal: Canal,
    ) -> Result<u32, Negado> {
        let i = self.indice(numero)?;
        if self.escuchas.len() >= MAX_ESCUCHAS {
            return Err(Negado::nuevo(Error::SinRecursos, "hay demasiados programas viendo televisión"));
        }
        if self.frontales[i].sintonizado.is_none() {
            return Err(Negado::nuevo(Error::EstadoIncorrecto, "el sintonizador no está sintonizado"));
        }
        let quiere = if programa_tv != 0 {
            Quiere::Programa(programa_tv)
        } else if pids.is_empty() {
            Quiere::Todo
        } else {
            let mut l = Pids::ninguno();
            for &p in pids {
                l.poner(p);
            }
            Quiere::Lista(l)
        };
        self.siguiente_escucha = self.siguiente_escucha.wrapping_add(1) & !MARCA_TV;
        let id = self.siguiente_escucha | MARCA_TV;
        self.escuchas.push(Escucha {
            id,
            conexion,
            programa: String::from(programa),
            frontal: numero,
            quiere,
            buzon: Buzon::nuevo(canal),
            pendiente: Vec::new(),
            perdidos: 0,
        });
        self.filtrar(equipos, i);
        if let Err(e) = self.emitir(equipos, i) {
            self.escuchas.pop();
            return Err(e);
        }
        Ok(id)
    }

    pub fn cerrar(&mut self, equipos: &mut [Equipo], conexion: u64, id: u32) -> Result<(), Negado> {
        let k = self
            .escuchas
            .iter()
            .position(|e| e.id == id && e.conexion == conexion)
            .ok_or_else(|| Negado::nuevo(Error::NoEncontrado, "esa escucha ya no está"))?;
        let e = self.escuchas.remove(k);
        self.soltar_si_sobra(equipos, e.frontal);
        Ok(())
    }

    pub fn cerrar_de(&mut self, equipos: &mut [Equipo], es: impl Fn(u64, &str) -> bool, motivo: Option<&str>) {
        let mut frontales = Vec::new();
        self.escuchas.retain_mut(|e| {
            if !es(e.conexion, &e.programa) {
                return true;
            }
            if let Some(m) = motivo {
                let _ = e.buzon.enviar(&mensaje(suceso::FALLO, e.id, 0, 0, 0, m.as_bytes()));
            }
            frontales.push(e.frontal);
            false
        });
        for numero in frontales {
            self.soltar_si_sobra(equipos, numero);
        }
    }

    fn soltar_si_sobra(&mut self, equipos: &mut [Equipo], numero: u32) {
        if self.escuchas.iter().any(|e| e.frontal == numero) {
            return;
        }
        if let Ok(i) = self.indice(numero) {
            self.callar(equipos, i);
        }
    }

    /// Le pide al aparato solo lo que alguien quiere, si sabe filtrar.
    fn filtrar(&mut self, equipos: &mut [Equipo], i: usize) {
        let f = &mut self.frontales[i];
        let mut todo = false;
        let mut union = f.tabla.pids();
        for e in self.escuchas.iter().filter(|e| e.frontal == f.numero) {
            let suyos = match &e.quiere {
                Quiere::Todo => {
                    todo = true;
                    continue;
                }
                Quiere::Programa(n) => f.tabla.pids_de(*n),
                Quiere::Lista(l) => l.clone(),
            };
            for p in suyos.lista() {
                union.poner(p);
            }
        }
        let filtro = if todo { None } else { Some(union.lista()) };
        if filtro == f.filtro {
            return;
        }
        if let Ok(s) = sintonizador(equipos, f.equipo) {
            // Si el aparato no filtra, entrega todo y aquí se escoge.
            let _ = s.filtrar(f.local, filtro.as_deref());
        }
        f.filtro = filtro;
    }

    /// Llegó transporte de un frontal.
    pub fn ts(&mut self, equipos: &mut [Equipo], equipo: u32, local: u8, datos: &[u8]) {
        let Some(i) = self.frontales.iter().position(|f| f.equipo == equipo && f.local == local) else { return };
        let f = &mut self.frontales[i];
        f.bytes = f.bytes.wrapping_add(datos.len() as u64);
        let numero = f.numero;
        let antes = f_largo(&f.tabla);
        let quieren: Vec<(usize, Option<Pids>)> = self
            .escuchas
            .iter()
            .enumerate()
            .filter(|(_, e)| e.frontal == numero)
            .map(|(k, e)| {
                let pids = match &e.quiere {
                    Quiere::Todo => None,
                    Quiere::Programa(n) => Some(f.tabla.pids_de(*n)),
                    Quiere::Lista(l) => Some(l.clone()),
                };
                (k, pids)
            })
            .collect();
        let tabla = &mut f.tabla;
        let escuchas = &mut self.escuchas;
        f.cortador.paquetes(datos, |p| {
            tabla.paquete(p);
            let pid = pid_de(p);
            for (k, pids) in &quieren {
                if pids.as_ref().is_none_or(|l| l.tiene(pid))
                    && let Some(e) = escuchas.get_mut(*k)
                {
                    e.pendiente.extend_from_slice(p);
                }
            }
        });
        for e in self.escuchas.iter_mut().filter(|e| !e.pendiente.is_empty()) {
            for trozo in e.pendiente.chunks(POR_MENSAJE) {
                if e.buzon.enviar(&mensaje(suceso::TS, e.id, 0, 0, 0, trozo)).is_err() {
                    e.perdidos = e.perdidos.wrapping_add(1);
                }
            }
            e.pendiente.clear();
        }
        // Una tabla nueva cambia lo que hay que pedirle al aparato.
        if antes != f_largo(&self.frontales[i].tabla) {
            self.filtrar(equipos, i);
        }
    }

    pub fn proximo_plazo(&self) -> Option<i64> {
        self.frontales
            .iter()
            .filter(|f| f.emitiendo && !self.escuchas.iter().any(|e| e.frontal == f.numero))
            .map(|f| f.desde.saturating_add(ESPERA_TABLAS))
            .min()
    }

    /// Calla los que emiten sin que nadie escuche.
    pub fn vencer(&mut self, equipos: &mut [Equipo]) {
        let ahora = monotonico();
        for i in 0..self.frontales.len() {
            let f = &self.frontales[i];
            if f.emitiendo
                && !self.escuchas.iter().any(|e| e.frontal == f.numero)
                && ahora.saturating_sub(f.desde) > ESPERA_TABLAS.saturating_add(1_000_000_000)
            {
                self.callar(equipos, i);
            }
        }
    }

    pub fn fallo_de(&mut self, equipos: &mut [Equipo], equipo: u32, local: u8, texto: &str) {
        let Some(i) = self.frontales.iter().position(|f| f.equipo == equipo && f.local == local) else { return };
        self.callar(equipos, i);
        let numero = self.frontales[i].numero;
        self.fallar(numero, texto);
    }

    pub fn suspender(&mut self, equipos: &mut [Equipo]) -> Vec<u32> {
        let mut callados = Vec::new();
        for i in 0..self.frontales.len() {
            if self.frontales[i].emitiendo {
                callados.push(self.frontales[i].numero);
                self.callar(equipos, i);
            }
        }
        callados
    }

    /// Vuelve a sintonizar y a emitir lo que estaba.
    pub fn reanudar(&mut self, equipos: &mut [Equipo], callados: &[u32]) {
        for &numero in callados {
            let Ok(i) = self.indice(numero) else { continue };
            let f = &mut self.frontales[i];
            let Some(p) = f.sintonizado.clone() else { continue };
            f.filtro = None;
            let local = f.local;
            let id = f.equipo;
            let resultado = sintonizador(equipos, id).and_then(|s| s.sintonizar(local, &p).map_err(|e: Fallo| e.into()));
            let resultado = resultado.and_then(|()| {
                self.filtrar(equipos, i);
                self.emitir(equipos, i)
            });
            if let Err(e) = resultado {
                self.fallar(numero, &format!("no volvió tras dormir: {}", e.texto));
            }
        }
    }

    pub fn vaciar_buzones(&mut self) -> impl Iterator<Item = &mut Buzon> {
        self.escuchas.iter_mut().map(|e| &mut e.buzon)
    }
}

/// Cuánto hay en las tablas: crece con cada programa y cada flujo.
fn f_largo(t: &Tabla) -> usize {
    t.programas.iter().map(|p| p.flujos.len() + 1).sum()
}
