//! El sintonizador visto por el servicio: las lecturas encoladas del transporte,
//! su parada, el retiro del aparato y el dormir. Lo que cambia de un aparato a
//! otro lo pone su `Puente`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::buses::usb::{AparatoUsb, Terminada, Transferencia};
use controlador::familias::camara::{ControladorCamara, EstadoSenal, InfoFrontal, Parametros, Sintonizador, Suceso};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Fallo, espera};

use crate::mando::{Lectura, Mando};
use crate::mandotablas::Mapa;

const AVISO_RETIRO: u32 = 1;
const AVISO_TS: u32 = 16;
/// Errores seguidos de lectura con que se da un flujo por perdido.
const ERRORES_SEGUIDOS: u32 = 8;
/// Paquetes de cada lectura isócrona.
pub const PAQUETES_ISO: usize = 64;

#[derive(Clone, Copy)]
pub enum Forma {
    Bulk(usize),
    Isocrona { largo: u32, paquetes: usize },
}

/// De dónde sale el transporte de un frontal.
#[derive(Clone, Copy)]
pub struct Toma {
    pub punto: u8,
    pub interfaz: u8,
    /// La alternativa que abre el punto, si hay que elegirla.
    pub alternativa: Option<u8>,
    pub forma: Forma,
    /// Lecturas a la vez.
    pub cola: usize,
}

pub trait Puente: Send {
    fn usb(&self) -> &dyn AparatoUsb;
    fn usb_mut(&mut self) -> &mut dyn AparatoUsb;
    fn frontales(&self) -> Vec<InfoFrontal>;
    fn sintonizar(&mut self, frontal: usize, parametros: &Parametros, diario: &mut Diario) -> Result<(), Fallo>;
    /// `emitiendo`: hay lecturas encoladas, así que no puede leer respuestas él.
    fn estado(&mut self, frontal: usize, emitiendo: bool) -> Result<EstadoSenal, Fallo>;
    fn filtrar(&mut self, _frontal: usize, _pids: Option<&[u16]>) -> Result<bool, Fallo> {
        Ok(false)
    }
    fn toma(&self, frontal: usize) -> Result<Toma, Fallo>;
    /// Deja que el aparato entregue el transporte.
    fn encender(&mut self, frontal: usize) -> Result<(), Fallo>;
    fn apagar(&mut self, frontal: usize) -> Result<(), Fallo>;
    /// El transporte que hay en una lectura terminada.
    fn recibir(&mut self, datos: Vec<u8>) -> Vec<u8> {
        datos
    }
    /// Las teclas de su mando a distancia y cada cuántos milisegundos se mira;
    /// `None`: sin mando conocido.
    fn mando(&self) -> Option<(Mapa, u64)> {
        None
    }
    fn leer_mando(&mut self) -> Result<Lectura, Fallo> {
        Ok(Lectura::Nada)
    }
    fn dormir(&mut self) -> Result<(), Fallo>;
    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo>;
    fn describir(&self) -> String;
}

struct Corriente {
    toma: Toma,
    ids: Vec<u64>,
    errores: u32,
    bytes: u64,
    /// Paquetes isócronos que llegaron mal.
    malos: u64,
}

pub struct Tele {
    puente: Box<dyn Puente>,
    avisos: Avisos,
    diario: Diario,
    flujos: Vec<Option<Corriente>>,
    ausente: bool,
    mando: Option<Mando>,
}

fn encolar(u: &dyn AparatoUsb, avisos: &Avisos, frontal: usize, c: &mut Corriente) -> Result<(), Fallo> {
    let que = match c.toma.forma {
        Forma::Bulk(largo) => Transferencia::Leer(largo),
        Forma::Isocrona { largo, paquetes } => Transferencia::LeerIsocrona(alloc::vec![largo; paquetes]),
    };
    let aviso = AVISO_TS.wrapping_add(frontal as u32);
    c.ids.push(u.encolar(c.toma.punto, que, avisos, aviso)?);
    Ok(())
}

/// Lo leído de una transferencia; de las isócronas, los paquetes buenos seguidos.
fn juntar(t: Terminada, forma: Forma, malos: &mut u64) -> Vec<u8> {
    let mut datos = t.datos;
    match forma {
        Forma::Bulk(_) => {
            datos.truncate(t.largo);
            datos
        }
        Forma::Isocrona { .. } => {
            let mut juntos = Vec::with_capacity(t.largo.min(datos.len()));
            for p in &t.paquetes {
                let desde = p.desplazamiento as usize;
                match desde.checked_add(p.largo as usize).and_then(|hasta| datos.get(desde..hasta)) {
                    Some(trozo) if p.bien => juntos.extend_from_slice(trozo),
                    _ => *malos = malos.saturating_add(1),
                }
            }
            juntos
        }
    }
}

impl Tele {
    pub fn nuevo(puente: Box<dyn Puente>, avisos: Avisos, diario: Diario) -> Result<Tele, Fallo> {
        puente.usb().avisar_retiro(&avisos, AVISO_RETIRO)?;
        let flujos = puente.frontales().iter().map(|_| None).collect();
        let mando = puente.mando().map(|(mapa, ritmo)| Mando::nuevo(mapa, ritmo, monotonico()));
        Ok(Tele { puente, avisos, diario, flujos, ausente: false, mando })
    }

    fn parar(&mut self, frontal: usize) {
        let Some(c) = self.flujos.get_mut(frontal).and_then(Option::take) else { return };
        let u = self.puente.usb();
        let _ = u.cancelar(c.toma.punto);
        for id in c.ids {
            // Un aparato quitado no las termina.
            let _ = espera::hasta(200_000, || !matches!(u.recoger(id), Err(e) if e.causa == Causa::Lleno));
        }
        if u.ausente() {
            return;
        }
        if let Err(e) = self.puente.apagar(frontal) {
            self.diario.avisar(format!("no se pudo apagar el transporte del frontal {frontal}: {e}"));
        }
        if c.toma.alternativa.is_some() && self.flujos.iter().all(Option::is_none) {
            let _ = self.puente.usb_mut().alternar(c.toma.interfaz, 0);
        }
    }

    fn arrancar(&mut self, frontal: usize) -> Result<(), Fallo> {
        if self.flujos.get(frontal).is_none_or(Option::is_some) {
            return Ok(());
        }
        let toma = self.puente.toma(frontal)?;
        // Cambiar de alternativa cortaría el transporte que ya esté saliendo.
        if let Some(a) = toma.alternativa
            && self.flujos.iter().all(Option::is_none)
        {
            self.puente.usb_mut().alternar(toma.interfaz, a).map_err(|e| e.en("elegir la alternativa del transporte"))?;
        }
        self.puente.encender(frontal).map_err(|e| e.en("encender el transporte"))?;
        let mut c = Corriente { toma, ids: Vec::new(), errores: 0, bytes: 0, malos: 0 };
        let mut fallo = None;
        for _ in 0..toma.cola {
            if let Err(e) = encolar(self.puente.usb(), &self.avisos, frontal, &mut c) {
                fallo = Some(e);
                break;
            }
        }
        let vacia = c.ids.is_empty();
        if let Some(slot) = self.flujos.get_mut(frontal) {
            *slot = Some(c);
        }
        match fallo {
            Some(e) if vacia => {
                self.parar(frontal);
                Err(e.en("encolar las lecturas del transporte"))
            }
            _ => Ok(()),
        }
    }

    fn atender_ts(&mut self, frontal: usize, id: u64, sucesos: &mut Vec<Suceso>) {
        let Some(c) = self.flujos.get_mut(frontal).and_then(Option::as_mut) else { return };
        let Some(i) = c.ids.iter().position(|&x| x == id) else { return };
        c.ids.swap_remove(i);
        let punto = c.toma.punto;
        match self.puente.usb().recoger(id) {
            Ok(t) => {
                c.errores = 0;
                let datos = juntar(t, c.toma.forma, &mut c.malos);
                c.bytes = c.bytes.saturating_add(datos.len() as u64);
                let ts = self.puente.recibir(datos);
                if !ts.is_empty() {
                    sucesos.push(Suceso::Ts { frontal: frontal as u8, datos: ts });
                }
            }
            Err(e) => {
                let u = self.puente.usb();
                if u.ausente() || e.causa == Causa::Ausente {
                    return;
                }
                if e.causa == Causa::Rechazado {
                    let _ = u.despejar(punto);
                }
                c.errores = c.errores.saturating_add(1);
                if c.errores >= ERRORES_SEGUIDOS {
                    let texto = format!("{ERRORES_SEGUIDOS} errores seguidos leyendo el transporte: {e}");
                    self.diario.avisar(texto.clone());
                    self.parar(frontal);
                    sucesos.push(Suceso::Fallo { camara: frontal as u8, texto });
                    return;
                }
            }
        }
        let Some(c) = self.flujos.get_mut(frontal).and_then(Option::as_mut) else { return };
        if let Err(e) = encolar(self.puente.usb(), &self.avisos, frontal, c)
            && c.ids.is_empty()
        {
            let texto = format!("no se pudo seguir leyendo el transporte: {e}");
            self.diario.avisar(texto.clone());
            self.parar(frontal);
            sucesos.push(Suceso::Fallo { camara: frontal as u8, texto });
        }
    }

    fn comprobar(&self, frontal: u8) -> Result<usize, Fallo> {
        let f = usize::from(frontal);
        if f >= self.flujos.len() {
            return Err(Fallo::nuevo(Causa::Argumento, "ese frontal no existe"));
        }
        Ok(f)
    }
}

impl Comun for Tele {
    fn describir(&self) -> String {
        let mut t = self.puente.describir();
        for (i, c) in self.flujos.iter().enumerate() {
            if let Some(c) = c {
                t.push_str(&format!(
                    "frontal {i}: transporte por {:#04x}, {} bytes, {} paquetes isócronos mal\n",
                    c.toma.punto, c.bytes, c.malos
                ));
            }
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente || self.puente.usb().ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        for f in 0..self.flujos.len() {
            if self.flujos[f].is_some() {
                self.parar(f);
                hecho.push(format!("transporte del frontal {f} detenido"));
            }
        }
        match self.puente.dormir() {
            Ok(()) => hecho.push(String::from("sintonizador apagado")),
            Err(e) => hecho.push(format!("no se pudo apagar el sintonizador: {e}")),
        }
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.puente.despertar(&mut self.diario)?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("aparato iniciado de nuevo")] })
    }
}

impl ControladorCamara for Tele {
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        if numero == AVISO_RETIRO {
            self.ausente = true;
        } else if let Some(f) = numero.checked_sub(AVISO_TS) {
            self.atender_ts(f as usize, paquete.datos[0], &mut sucesos);
        }
        sucesos
    }

    fn sintonizador(&mut self) -> Option<&mut dyn Sintonizador> {
        Some(self)
    }

    fn tiene_teclas(&self) -> bool {
        self.mando.is_some()
    }

    fn proximo_plazo(&self) -> Option<i64> {
        self.mando.as_ref().filter(|_| !self.ausente()).and_then(Mando::plazo)
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        if self.ausente() {
            return sucesos;
        }
        let Some(mando) = &mut self.mando else { return sucesos };
        let ahora = monotonico();
        if mando.toca(ahora) {
            match self.puente.leer_mando() {
                Ok(lectura) => mando.leido(ahora, lectura, &mut sucesos),
                Err(e) => {
                    if mando.fallo(ahora) {
                        self.diario.avisar(format!("el mando a distancia se deja de leer: {e}"));
                    }
                }
            }
        }
        mando.vencer(ahora, &mut sucesos);
        sucesos
    }
}

impl Sintonizador for Tele {
    fn frontales(&self) -> Vec<InfoFrontal> {
        self.puente.frontales()
    }

    fn sintonizar(&mut self, frontal: u8, parametros: &Parametros) -> Result<(), Fallo> {
        let f = self.comprobar(frontal)?;
        self.parar(f);
        self.puente.sintonizar(f, parametros, &mut self.diario)
    }

    fn estado(&mut self, frontal: u8) -> Result<EstadoSenal, Fallo> {
        let f = self.comprobar(frontal)?;
        let emitiendo = self.flujos.get(f).is_some_and(Option::is_some);
        self.puente.estado(f, emitiendo)
    }

    fn filtrar(&mut self, frontal: u8, pids: Option<&[u16]>) -> Result<bool, Fallo> {
        let f = self.comprobar(frontal)?;
        self.puente.filtrar(f, pids)
    }

    fn empezar_ts(&mut self, frontal: u8) -> Result<(), Fallo> {
        let f = self.comprobar(frontal)?;
        self.arrancar(f)
    }

    fn parar_ts(&mut self, frontal: u8) {
        self.parar(usize::from(frontal));
    }
}

impl Drop for Tele {
    fn drop(&mut self) {
        for f in 0..self.flujos.len() {
            self.parar(f);
        }
        if !self.puente.usb().ausente() {
            let _ = self.puente.dormir();
        }
    }
}
