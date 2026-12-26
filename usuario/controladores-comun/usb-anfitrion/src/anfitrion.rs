//! El `AnfitrionUsb` de cualquier `Chip`.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::{Comun, Reanudacion};
use controlador::familias::usb::{
    AnfitrionUsb, Capacidades, Conexion, DatosConcentrador, Datos, EstadoPuerto, Modo, NuevoAparato, Pedido, Prueba,
    Punto, PuertoRaiz, PuntoNuevo, Suceso, Terminada, TipoPunto, Tt, Velocidad,
};
use controlador::pci::Dma;
use controlador::{Causa, Fallo};

use crate::chip::{Chip, DatosPunto, Envio, Senal, TtPunto};
use crate::memoria::{Bufer, Desc, Pozo, Reserva};

/// Direcciones de un bus USB: 1..=127.
const MAX_RANURAS: usize = 127;
/// Transferencias encoladas en un punto como mucho.
const MAX_EN_COLA: usize = 128;

struct Pendiente<C: Chip> {
    id: u64,
    trabajo: C::Trabajo,
    bufer: Bufer,
    setup: Option<Desc>,
    /// Hay que devolver lo leído.
    copiar: bool,
}

struct Abierto<C: Chip> {
    datos: DatosPunto,
    hw: C::Punto,
    cola: VecDeque<Pendiente<C>>,
    /// Detenido por un error hasta `cancelar`.
    detenido: bool,
}

struct Aparato<C: Chip> {
    velocidad: Velocidad,
    direccion: u8,
    tt: Option<Tt>,
    puerto_raiz: u8,
    puntos: BTreeMap<u8, Abierto<C>>,
}

pub struct Anfitrion<C: Chip> {
    chip: C,
    /// Por ranura menos 1.
    aparatos: Vec<Option<Aparato<C>>>,
    sucesos: VecDeque<Suceso>,
    reserva: Reserva,
    /// Los 8 bytes de `SETUP` de cada control en vuelo.
    setups: Pozo,
    muerto: bool,
    suspendido: bool,
}

fn punto_cero(paquete: u16) -> Punto {
    Punto {
        direccion: 0,
        tipo: TipoPunto::Control,
        atributos: 0,
        paquete_maximo: paquete,
        por_intervalo: 1,
        intervalo: 0,
        rafaga: 1,
        corrientes: 0,
    }
}

fn no_esta(ranura: u8) -> Fallo {
    Fallo::nuevo(Causa::Ausente, format!("la ranura {} no existe", ranura))
}

fn sin_punto(ranura: u8, punto: u8) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("el punto {:#04x} de la ranura {} no está abierto", punto, ranura))
}

/// Saca de la cola lo terminado y lo cuenta.
fn recoger<C: Chip>(
    chip: &mut C,
    reserva: &mut Reserva,
    setups: &mut Pozo,
    sucesos: &mut VecDeque<Suceso>,
    ranura: u8,
    p: &mut Abierto<C>,
) {
    while !p.detenido {
        let Some(t) = p.cola.front_mut() else { return };
        let Some(r) = chip.examinar(&mut p.hw, &mut t.trabajo) else { return };
        let Some(t) = p.cola.pop_front() else { return };
        chip.soltar(&mut p.hw, t.trabajo);
        let iso = p.datos.punto.tipo == TipoPunto::Isocrono;
        let largo = r.largo.min(t.bufer.largo());
        let mut datos = Vec::new();
        if t.copiar {
            // En una isócrona los paquetes quedan en su sitio, con huecos.
            datos = alloc::vec![0; if iso { t.bufer.largo() } else { largo }];
            controlador::pci::dma::recoger();
            t.bufer.copiar_de(0, &mut datos);
        }
        if let Some(s) = t.setup {
            setups.soltar(s);
        }
        reserva.devolver(t.bufer);
        p.detenido = !iso && r.fin.detiene();
        sucesos.push_back(Suceso::Terminada(Terminada {
            ranura,
            punto: p.datos.punto.direccion,
            id: t.id,
            fin: r.fin,
            codigo: r.codigo,
            largo,
            datos,
            paquetes: r.paquetes,
            trama: r.trama,
        }));
    }
}

/// Detiene el punto y suelta lo encolado sin contarlo. Si el controlador no lo
/// suelta, su memoria se deja donde está: liberarla sería peor.
fn descartar<C: Chip>(
    chip: &mut C,
    reserva: &mut Reserva,
    setups: &mut Pozo,
    p: &mut Abierto<C>,
    ids: &mut Vec<u64>,
) -> Result<(), Fallo> {
    chip.parar(&mut p.hw)?;
    for t in p.cola.drain(..) {
        ids.push(t.id);
        chip.soltar(&mut p.hw, t.trabajo);
        if let Some(s) = t.setup {
            setups.soltar(s);
        }
        reserva.devolver(t.bufer);
    }
    p.detenido = false;
    Ok(())
}

fn quitar_punto<C: Chip>(chip: &mut C, reserva: &mut Reserva, setups: &mut Pozo, mut p: Abierto<C>) {
    match descartar(chip, reserva, setups, &mut p, &mut Vec::new()) {
        Ok(()) => chip.cerrar(p.hw),
        Err(_) => core::mem::forget(p),
    }
}

impl<C: Chip> Anfitrion<C> {
    pub fn nuevo(chip: C) -> Anfitrion<C> {
        let reserva = Reserva::nueva(chip.dma());
        let setups = Pozo::nuevo(chip.dma(), 16, 8);
        let mut aparatos = Vec::new();
        aparatos.resize_with(MAX_RANURAS, || None);
        Anfitrion { chip, aparatos, sucesos: VecDeque::new(), reserva, setups, muerto: false, suspendido: false }
    }

    fn aparato(&mut self, ranura: u8) -> Result<&mut Aparato<C>, Fallo> {
        self.aparatos.get_mut(usize::from(ranura).wrapping_sub(1)).and_then(Option::as_mut).ok_or_else(|| no_esta(ranura))
    }

    fn datos_punto(&self, ranura: u8, a: &Aparato<C>, punto: Punto) -> DatosPunto {
        let tt = a.tt.and_then(|t| {
            let c = self.aparatos.get(usize::from(t.concentrador).wrapping_sub(1))?.as_ref()?;
            Some(TtPunto {
                ranura: t.concentrador,
                direccion: c.direccion,
                puerto: t.puerto,
                multiple: t.multiple,
                pensar: t.pensar,
            })
        });
        DatosPunto { ranura, aparato: a.direccion, velocidad: a.velocidad, tt, puerto_raiz: a.puerto_raiz, punto }
    }

    fn abrir_uno(&mut self, datos: DatosPunto) -> Result<Abierto<C>, Fallo> {
        let hw = self.chip.abrir(&datos)?;
        Ok(Abierto { datos, hw, cola: VecDeque::new(), detenido: false })
    }

    /// Vuelve a escribir el punto 0 (dirección o paquete nuevos).
    fn rehacer_cero(&mut self, ranura: u8, direccion: Option<u8>, paquete: Option<u16>) -> Result<(), Fallo> {
        let a = self.aparato(ranura)?;
        let p = a.puntos.get(&0).ok_or_else(|| sin_punto(ranura, 0))?;
        if !p.cola.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "el punto 0 tiene transferencias encoladas"));
        }
        let mut datos = p.datos;
        datos.aparato = direccion.unwrap_or(datos.aparato);
        datos.punto.paquete_maximo = paquete.unwrap_or(datos.punto.paquete_maximo);
        let Some(p) = self.aparatos[usize::from(ranura) - 1].as_mut().and_then(|a| a.puntos.get_mut(&0)) else {
            return Err(no_esta(ranura));
        };
        self.chip.redireccionar(&mut p.hw, &datos)?;
        p.datos = datos;
        if let Some(a) = self.aparatos[usize::from(ranura) - 1].as_mut() {
            a.direccion = datos.aparato;
        }
        Ok(())
    }

    /// Olvida todos los aparatos; devuelve cuántas transferencias se perdieron.
    fn olvidar(&mut self) -> usize {
        let mut perdidas = 0;
        for lugar in &mut self.aparatos {
            let Some(a) = lugar.take() else { continue };
            for (_, p) in a.puntos {
                perdidas += p.cola.len();
                quitar_punto(&mut self.chip, &mut self.reserva, &mut self.setups, p);
            }
        }
        self.sucesos.clear();
        perdidas
    }

    fn retomar(&mut self, mut notas: Vec<String>) -> Result<Reanudacion, Fallo> {
        let perdidas = self.olvidar();
        self.chip.reiniciar()?;
        self.muerto = false;
        notas.push(String::from("controlador reiniciado; los aparatos vuelven a enumerarse"));
        self.revisar();
        Ok(Reanudacion { retomado: true, perdidas, notas })
    }
}

impl<C: Chip> Comun for Anfitrion<C> {
    fn describir(&self) -> String {
        let mut s = self.chip.describir();
        for (i, a) in self.aparatos.iter().enumerate() {
            let Some(a) = a else { continue };
            s.push_str(&format!("ranura {}: dirección {}, {:?}\n", i + 1, a.direccion, a.velocidad));
            for p in a.puntos.values() {
                s.push_str(&format!(
                    "  punto {:#04x} {:?}: {} en cola{}\n",
                    p.datos.punto.direccion,
                    p.datos.punto.tipo,
                    p.cola.len(),
                    if p.detenido { ", detenido por un error" } else { "" }
                ));
            }
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.chip.diario().lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.chip.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        // Lo que ya terminó se cuenta; lo demás sigue encolado y corre al volver.
        self.revisar();
        self.suspendido = true;
        self.chip.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        let mut notas = Vec::new();
        if self.chip.reanudar(&mut notas)? {
            return self.retomar(notas);
        }
        self.revisar();
        Ok(Reanudacion { retomado: false, perdidas: 0, notas })
    }
}

impl<C: Chip> AnfitrionUsb for Anfitrion<C> {
    fn capacidades(&self) -> Capacidades {
        self.chip.capacidades()
    }

    fn puertos(&self) -> Vec<PuertoRaiz> {
        self.chip.puertos()
    }

    fn dma(&self) -> &Dma {
        self.chip.dma()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {
        self.chip.atender();
        self.revisar();
    }

    fn revisar(&mut self) {
        if self.suspendido || self.muerto {
            return;
        }
        let mut senales = Vec::new();
        self.chip.sondear(&mut senales);
        // Lo terminado antes de morir se cuenta.
        for (i, a) in self.aparatos.iter_mut().enumerate() {
            let Some(a) = a else { continue };
            for p in a.puntos.values_mut() {
                recoger(&mut self.chip, &mut self.reserva, &mut self.setups, &mut self.sucesos, i as u8 + 1, p);
            }
        }
        for s in senales {
            match s {
                Senal::Puerto(n) => {
                    if !self.sucesos.iter().any(|x| matches!(x, Suceso::Puerto(m) if *m == n)) {
                        self.sucesos.push_back(Suceso::Puerto(n));
                    }
                }
                Senal::Muerto(texto) => {
                    self.muerto = true;
                    self.sucesos.push_back(Suceso::Muerto(texto));
                }
            }
        }
    }

    fn tomar(&mut self) -> Option<Suceso> {
        self.sucesos.pop_front()
    }

    fn sin_interrupciones(&self) -> bool {
        self.chip.sin_interrupciones()
    }

    fn estado_puerto(&mut self, puerto: u8) -> Result<EstadoPuerto, Fallo> {
        self.chip.estado_puerto(puerto)
    }

    fn borrar_cambios(&mut self, puerto: u8, cambios: u32) -> Result<(), Fallo> {
        self.chip.borrar_cambios(puerto, cambios)
    }

    fn conectar_puerto(&mut self, puerto: u8, asentar: bool) -> Result<Conexion, Fallo> {
        self.chip.conectar_puerto(puerto, asentar)
    }

    fn energia_puerto(&mut self, puerto: u8, encender: bool) -> Result<(), Fallo> {
        self.chip.energia_puerto(puerto, encender)
    }

    fn deshabilitar_puerto(&mut self, puerto: u8) -> Result<(), Fallo> {
        self.chip.deshabilitar_puerto(puerto)
    }

    fn suspender_puerto(&mut self, puerto: u8, despertar: bool) -> Result<(), Fallo> {
        self.chip.suspender_puerto(puerto, despertar)
    }

    fn reanudar_puerto(&mut self, puerto: u8) -> Result<(), Fallo> {
        self.chip.reanudar_puerto(puerto)
    }

    fn probar_puerto(&mut self, puerto: u8, prueba: Prueba) -> Result<(), Fallo> {
        self.chip.probar_puerto(puerto, prueba)
    }

    fn agregar(&mut self, nuevo: &NuevoAparato) -> Result<u8, Fallo> {
        let velocidad = nuevo.velocidad.velocidad;
        let paquete = match velocidad {
            Velocidad::Baja => 8,
            Velocidad::Completa | Velocidad::Alta => 64,
            Velocidad::Super | Velocidad::SuperPlus => {
                return Err(Fallo::no_soportado("un aparato de SuperSpeed en un bus USB 2"));
            }
        };
        let libre = self.aparatos.iter().position(Option::is_none);
        let i = libre.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el bus ya tiene 127 aparatos"))?;
        let ranura = i as u8 + 1;
        let mut a = Aparato {
            velocidad,
            direccion: 0,
            tt: nuevo.tt,
            puerto_raiz: nuevo.puerto_raiz,
            puntos: BTreeMap::new(),
        };
        let datos = self.datos_punto(ranura, &a, punto_cero(paquete));
        a.puntos.insert(0, self.abrir_uno(datos)?);
        self.aparatos[i] = Some(a);
        Ok(ranura)
    }

    fn direccionar(&mut self, ranura: u8, direccion: u8, _solo_abrir: bool) -> Result<(), Fallo> {
        if direccion > 127 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("dirección USB {}", direccion)));
        }
        self.rehacer_cero(ranura, Some(direccion), None)
    }

    fn direccion(&self, ranura: u8) -> u8 {
        self.aparatos.get(usize::from(ranura).wrapping_sub(1)).and_then(Option::as_ref).map_or(0, |a| a.direccion)
    }

    fn fijar_paquete_cero(&mut self, ranura: u8, bytes: u16) -> Result<(), Fallo> {
        if !matches!(bytes, 8 | 16 | 32 | 64) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("paquete de {} bytes en el punto 0", bytes)));
        }
        self.rehacer_cero(ranura, None, Some(bytes))
    }

    fn fijar_concentrador(&mut self, ranura: u8, _datos: &DatosConcentrador) -> Result<(), Fallo> {
        // Lo del traductor llega con cada aparato que cuelga de él (`Tt`).
        self.aparato(ranura).map(|_| ())
    }

    fn reiniciado(&mut self, ranura: u8) -> Result<(), Fallo> {
        let a = self.aparatos.get_mut(usize::from(ranura).wrapping_sub(1)).and_then(Option::as_mut);
        let a = a.ok_or_else(|| no_esta(ranura))?;
        let otros: Vec<u8> = a.puntos.keys().copied().filter(|&k| k != 0).collect();
        let quitados: Vec<Abierto<C>> = otros.iter().filter_map(|k| a.puntos.remove(k)).collect();
        for p in quitados {
            quitar_punto(&mut self.chip, &mut self.reserva, &mut self.setups, p);
        }
        let Some(p) = self.aparatos[usize::from(ranura) - 1].as_mut().and_then(|a| a.puntos.get_mut(&0)) else {
            return Err(sin_punto(ranura, 0));
        };
        descartar(&mut self.chip, &mut self.reserva, &mut self.setups, p, &mut Vec::new())?;
        self.chip.vaciar(&mut p.hw);
        self.rehacer_cero(ranura, Some(0), None)
    }

    fn quitar(&mut self, ranura: u8) {
        let Some(a) = self.aparatos.get_mut(usize::from(ranura).wrapping_sub(1)).and_then(Option::take) else { return };
        for (_, p) in a.puntos {
            quitar_punto(&mut self.chip, &mut self.reserva, &mut self.setups, p);
        }
        self.sucesos.retain(|s| !matches!(s, Suceso::Terminada(t) if t.ranura == ranura));
    }

    fn abrir(&mut self, ranura: u8, cerrar: &[u8], abrir: &[PuntoNuevo]) -> Result<(), Fallo> {
        let a = self.aparatos.get_mut(usize::from(ranura).wrapping_sub(1)).and_then(Option::as_mut);
        let a = a.ok_or_else(|| no_esta(ranura))?;
        for &k in cerrar {
            match a.puntos.get(&k) {
                Some(p) if p.cola.is_empty() && k != 0 => {}
                Some(_) => return Err(Fallo::nuevo(Causa::Argumento, format!("el punto {:#04x} no se puede cerrar", k))),
                None => return Err(sin_punto(ranura, k)),
            }
        }
        for n in abrir {
            let k = n.punto.direccion;
            if k & 0x0f == 0 || (a.puntos.contains_key(&k) && !cerrar.contains(&k)) {
                return Err(Fallo::nuevo(Causa::Argumento, format!("el punto {:#04x} no se puede abrir", k)));
            }
        }
        // Primero se cierran, para que su ancho de banda cuente como libre.
        let mut viejos = Vec::new();
        for k in cerrar {
            if let Some(p) = a.puntos.remove(k) {
                viejos.push(p.datos);
                quitar_punto(&mut self.chip, &mut self.reserva, &mut self.setups, p);
            }
        }
        let mut nuevos: Vec<Abierto<C>> = Vec::new();
        let mut fallo = None;
        for n in abrir {
            let Some(a) = self.aparatos[usize::from(ranura) - 1].as_ref() else { return Err(no_esta(ranura)) };
            let datos = self.datos_punto(ranura, a, n.punto);
            match self.abrir_uno(datos) {
                Ok(p) => nuevos.push(p),
                Err(f) => {
                    fallo = Some(f.en(&format!("abrir el punto {:#04x}", n.punto.direccion)));
                    break;
                }
            }
        }
        if fallo.is_some() {
            for p in nuevos.drain(..) {
                quitar_punto(&mut self.chip, &mut self.reserva, &mut self.setups, p);
            }
            for datos in viejos {
                nuevos.push(self.abrir_uno(datos).map_err(|f| f.en("volver a abrir lo que había"))?);
            }
        }
        if let Some(a) = self.aparatos[usize::from(ranura) - 1].as_mut() {
            for p in nuevos {
                a.puntos.insert(p.datos.punto.direccion, p);
            }
        }
        fallo.map_or(Ok(()), Err)
    }

    fn encolar(&mut self, ranura: u8, pedido: &Pedido<'_>) -> Result<(), Fallo> {
        if self.muerto {
            return Err(Fallo::ausente("el controlador"));
        }
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el controlador está suspendido"));
        }
        let capacidades = self.chip.capacidades();
        let p = self
            .aparatos
            .get_mut(usize::from(ranura).wrapping_sub(1))
            .and_then(Option::as_mut)
            .ok_or_else(|| no_esta(ranura))?
            .puntos
            .get_mut(&pedido.punto)
            .ok_or_else(|| sin_punto(ranura, pedido.punto))?;
        if p.detenido {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el punto {:#04x} está detenido por un error", pedido.punto)));
        }
        if p.cola.len() >= MAX_EN_COLA {
            return Err(Fallo::nuevo(Causa::Lleno, "la cola del punto está llena"));
        }
        let tipo = p.datos.punto.tipo;
        let largo = pedido.datos.largo();
        if largo > capacidades.max_transferencia {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una transferencia de {} bytes", largo)));
        }
        let mal = |texto: &str| Fallo::nuevo(Causa::Argumento, texto);
        let (mut setup_bytes, mut vacio, mut paquetes, mut trama) = (None, false, &[][..], None);
        let mut entra = p.datos.entra();
        match pedido.modo {
            Modo::Control(s) => {
                if tipo != TipoPunto::Control || usize::from(u16::from_le_bytes([s[6], s[7]])) != largo {
                    return Err(mal("un control en un punto que no lo es, o su wLength no es el largo de los datos"));
                }
                entra = s[0] & 0x80 != 0;
                setup_bytes = Some(s);
            }
            Modo::Normal { vacio: v, corriente } => {
                if !matches!(tipo, TipoPunto::Bulk | TipoPunto::Interrupcion) || corriente != 0 {
                    return Err(mal("el punto no es de bulk ni de interrupción, o no tiene corrientes"));
                }
                vacio = v && !entra;
            }
            Modo::Isocrona { paquetes: q, trama: t } => {
                let por_intervalo = p.datos.paquete() * p.datos.multiplo() as usize;
                if tipo != TipoPunto::Isocrono
                    || q.is_empty()
                    || q.len() > capacidades.max_paquetes
                    || q.iter().any(|&n| n as usize > por_intervalo)
                    || q.iter().map(|&n| n as usize).sum::<usize>() != largo
                {
                    return Err(mal("los paquetes no caben en el punto isócrono o no suman el largo"));
                }
                (paquetes, trama) = (q, t);
            }
        }
        if largo != 0 && pedido.datos.entran() != entra {
            return Err(mal("el sentido de los datos no es el del punto"));
        }
        let contiguo = tipo == TipoPunto::Isocrono;
        let bufer = match pedido.datos {
            Datos::Nada => Bufer::vacio(),
            Datos::Salen(b) => {
                let bufer = self.reserva.tomar(b.len(), contiguo)?;
                bufer.copiar_a(0, b);
                bufer
            }
            Datos::Entran(n) => {
                let bufer = self.reserva.tomar(n, contiguo)?;
                // Los huecos de una isócrona no pueden traer datos de otro.
                if contiguo {
                    bufer.poner_cero();
                }
                bufer
            }
            Datos::Fijados { tramos, largo, .. } => {
                if !capacidades.fijados {
                    return Err(Fallo::no_soportado("transferir desde memoria fijada"));
                }
                self.reserva.fijados(tramos, largo)?
            }
        };
        let setup = match setup_bytes {
            Some(s) => {
                let d = self.setups.tomar()?;
                self.setups.poner(d, 0, u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
                self.setups.poner(d, 1, u32::from_le_bytes([s[4], s[5], s[6], s[7]]));
                Some(d)
            }
            None => None,
        };
        let envio = Envio {
            tipo,
            setup: setup.map(|d| self.setups.bus(d)),
            datos: &bufer,
            largo,
            entra,
            vacio,
            paquetes,
            trama,
        };
        controlador::pci::dma::publicar();
        match self.chip.enviar(&mut p.hw, &envio) {
            Ok(trabajo) => {
                let copiar = matches!(pedido.datos, Datos::Entran(_));
                p.cola.push_back(Pendiente { id: pedido.id, trabajo, bufer, setup, copiar });
                Ok(())
            }
            Err(f) => {
                if let Some(s) = setup {
                    self.setups.soltar(s);
                }
                self.reserva.devolver(bufer);
                Err(f)
            }
        }
    }

    fn cancelar(&mut self, ranura: u8, punto: u8) -> Result<Vec<u64>, Fallo> {
        let p = self
            .aparatos
            .get_mut(usize::from(ranura).wrapping_sub(1))
            .and_then(Option::as_mut)
            .ok_or_else(|| no_esta(ranura))?
            .puntos
            .get_mut(&punto)
            .ok_or_else(|| sin_punto(ranura, punto))?;
        let mut ids = Vec::new();
        self.chip.parar(&mut p.hw).map_err(|f| f.en("cancelar"))?;
        // Lo que alcanzó a terminar sale como terminado.
        p.detenido = false;
        recoger(&mut self.chip, &mut self.reserva, &mut self.setups, &mut self.sucesos, ranura, p);
        descartar(&mut self.chip, &mut self.reserva, &mut self.setups, p, &mut ids)?;
        self.chip.vaciar(&mut p.hw);
        Ok(ids)
    }

    fn reiniciar_secuencia(&mut self, ranura: u8, punto: u8) -> Result<(), Fallo> {
        let p = self
            .aparatos
            .get_mut(usize::from(ranura).wrapping_sub(1))
            .and_then(Option::as_mut)
            .ok_or_else(|| no_esta(ranura))?
            .puntos
            .get_mut(&punto)
            .ok_or_else(|| sin_punto(ranura, punto))?;
        if !p.cola.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "el punto tiene transferencias encoladas"));
        }
        self.chip.secuencia_cero(&mut p.hw);
        Ok(())
    }

    fn detener(&mut self, ranura: u8, punto: u8) -> Result<(), Fallo> {
        let p = self.aparatos.get_mut(usize::from(ranura).wrapping_sub(1)).and_then(Option::as_mut);
        let p = p.ok_or_else(|| no_esta(ranura))?.puntos.get_mut(&punto).ok_or_else(|| sin_punto(ranura, punto))?;
        self.chip.parar(&mut p.hw)
    }

    fn continuar(&mut self, ranura: u8, punto: u8) -> Result<(), Fallo> {
        let p = self.aparatos.get_mut(usize::from(ranura).wrapping_sub(1)).and_then(Option::as_mut);
        let p = p.ok_or_else(|| no_esta(ranura))?.puntos.get_mut(&punto).ok_or_else(|| sin_punto(ranura, punto))?;
        self.chip.seguir(&mut p.hw);
        Ok(())
    }

    fn trama(&self) -> Result<u32, Fallo> {
        self.chip.trama()
    }

    fn ocupacion(&mut self, _puerto: u8) -> Result<u32, Fallo> {
        Ok(self.chip.ocupacion())
    }

    fn recuperar(&mut self) -> Result<Reanudacion, Fallo> {
        self.chip.apagar();
        self.suspendido = false;
        self.retomar(Vec::new())
    }
}
