//! El reparto del ancho de los enlaces entre USB 3, PCIe y los monitores.
//!
//! El vídeo se aparta entero, USB 3 usa lo que quede y cede cuando hace falta, y
//! PCIe toma lo libre sin apartar nada. En los enlaces de USB4 v2, si los
//! monitores piden más de lo que da un sentido, se le pasan carriles del otro.
//!
//! Todo en Mbit/s. Los enlaces se cuentan con un diez por ciento menos.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::dominio::{Dominio, Novedad, Tarea};
use crate::registros::tipo;
use crate::topologia::{Ad, ancho};
use crate::tmu::ModoTmu;
use crate::tuneles::pcie::RESERVA_V2;
use crate::tuneles::{Banda, Clase, Estado};

/// Grupos de reparto: los números van de 1 a 7.
pub const GRUPOS: usize = 7;
/// Un enlace asimétrico de 40 Gbit/s por carril en su sentido ancho.
const MAYOR: i32 = 120_000;
/// Lo que queda en el sentido angosto.
const ANGOSTO: i32 = 36_000;
/// Desde cuánto vídeo conviene hacerlo asimétrico.
const UMBRAL: i32 = 45_000;
/// Lo que una tarjeta devuelve se le guarda este tiempo, por si cambia de modo.
const RESERVA_MS: u64 = 10_000;
const REPETIR_PEDIDO: u8 = 3;

/// Entradas DP que comparten los mismos enlaces.
#[derive(Clone, Debug, Default)]
pub struct Grupo {
    pub miembros: Vec<Ad>,
    pub reservado: i32,
}

fn uno_y_tres(velocidad: i32, baja: bool) -> Banda {
    if baja { Banda { arriba: velocidad, abajo: 3 * velocidad } } else { Banda { arriba: 3 * velocidad, abajo: velocidad } }
}

impl Dominio {
    /// Lo más que da un carril de los que cruza `origen`→`destino`.
    fn maximo_enlace(&mut self, baja: bool, a: Ad, asimetrico: bool) -> Result<Banda, Fallo> {
        let sube = self.topo.es_subida(a);
        // Visto por el de arriba, mandar por tres carriles es bajar.
        let (velocidad, cual) = if sube {
            let x = self.topo.enr(a.e)?;
            (x.velocidad, x.ancho)
        } else {
            (self.velocidad(a)?, self.ancho(a)?)
        };
        let v = i32::from(velocidad) * 1000;
        let b = match cual {
            ancho::ASIMETRICO_TX => uno_y_tres(v, !sube),
            ancho::ASIMETRICO_RX => uno_y_tres(v, sube),
            _ if asimetrico && self.puede_asimetrico(a, sube == baja) => uno_y_tres(v, baja),
            n => {
                let v = v * i32::from(n.min(2));
                Banda { arriba: v, abajo: v }
            }
        };
        Ok(Banda { arriba: b.arriba - b.arriba / 10, abajo: b.abajo - b.abajo / 10 })
    }

    /// El carril puede recibir (o mandar) por tres.
    fn puede_asimetrico(&mut self, a: Ad, recibir: bool) -> bool {
        self.admite_ancho(a, if recibir { ancho::ASIMETRICO_RX } else { ancho::ASIMETRICO_TX })
    }

    /// El túnel USB 3 del enrutador del equipo por el que pasa lo que va entre
    /// dos adaptadores.
    pub(crate) fn usb3_del_paso(&self, origen: Ad, destino: Ad) -> Option<u32> {
        let hondo = if self.hacia_abajo(origen, destino) { destino.e } else { origen.e };
        let raiz = self.topo.raiz?;
        if hondo == raiz {
            return None;
        }
        let puerto = Ad { e: raiz, p: crate::topologia::puerto_en(self.topo.ruta(hondo), 0) };
        let abajo = self.bajada_de(puerto, tipo::USB3_ABAJO)?;
        self.buscar_tunel(Clase::Usb3, Some(abajo), None)
    }

    /// El adaptador de bajada de un protocolo que corresponde a un puerto de un
    /// enrutador USB4: el enésimo para el enésimo puerto.
    pub(crate) fn bajada_de(&self, puerto: Ad, t: u32) -> Option<Ad> {
        let n = self
            .topo
            .puertos_de(puerto.e, tipo::CARRIL)
            .into_iter()
            .filter(|a| !self.topo.es_subida(*a) && self.topo.ad(*a).carril == 0)
            .position(|a| a == puerto)?;
        self.topo.puertos_de(puerto.e, t).get(n).copied()
    }

    /// Lo que PCIe tiene siempre en un enlace de USB4 v2.
    fn reserva_pcie(&mut self, a: Ad) -> Result<Banda, Fallo> {
        let nada = Ok(Banda::default());
        let Some(otro) = self.topo.ad(a).remoto else { return nada };
        if !self.permitidos.pcie || self.generacion_enlace(a)? < 4 {
            return nada;
        }
        let (arriba, abajo) = if self.topo.es_subida(a) { (a.e, otro.e) } else { (otro.e, a.e) };
        let hay = |e: u32, t: u32| self.topo.ver(e).is_some_and(|x| x.primero(t).is_some());
        if hay(arriba, tipo::PCIE_ARRIBA) && hay(abajo, tipo::PCIE_ABAJO) {
            return Ok(Banda { arriba: RESERVA_V2, abajo: RESERVA_V2 });
        }
        nada
    }

    /// Lo que ocupan los monitores en el enlace de `a`, sin contar el propio
    /// túnel `origen`→`destino`.
    fn consumo_dp(&mut self, origen: Ad, destino: Ad, a: Ad) -> Result<Banda, Fallo> {
        let mut suma = Banda::default();
        let mut contados: Vec<u8> = Vec::new();
        let mut reservado = 0i32;
        for id in self.tuneles.keys().copied().collect::<Vec<_>>() {
            let Some(t) = self.tuneles.get(&id) else { continue };
            if t.clase != Clase::Dp || self.tunel_invalido(t) || !t.pasa_por(a) {
                continue;
            }
            let propio = t.origen == origen && t.destino == destino;
            if let Some(g) = self.topo.ad(t.origen).grupo.filter(|g| !contados.contains(g)) {
                contados.push(g);
                reservado = reservado.saturating_add(self.grupo(g).map_or(0, |g| g.reservado));
            }
            if !propio {
                suma = suma + self.dp_consumido(id)?;
            }
        }
        Ok(suma + Banda::sentido(self.hacia_abajo(origen, destino), reservado))
    }

    /// Lo que queda libre entre dos adaptadores: lo del enlace más ocupado. Con
    /// `asimetrico`, contando lo que se ganaría al cambiar los carriles.
    pub(crate) fn ancho_libre(&mut self, origen: Ad, destino: Ad, asimetrico: bool) -> Result<Banda, Fallo> {
        let baja = self.hacia_abajo(origen, destino);
        let mut libre = Banda { arriba: MAYOR, abajo: MAYOR };
        // Un túnel USB 3 no se cuenta a sí mismo.
        let de_usb3 = self.topo.ad(origen).es(tipo::USB3_ABAJO) || self.topo.ad(destino).es(tipo::USB3_ARRIBA);
        for a in self.topo.trayecto(origen, destino) {
            if !self.topo.ad(a).es_carril() {
                continue;
            }
            let mut queda = self.maximo_enlace(baja, a, asimetrico)?;
            if !de_usb3 {
                if let Some(id) = self.usb3_del_paso(origen, destino) {
                    queda = queda - self.usb3_consumido(id)?;
                }
            }
            queda = queda - self.reserva_pcie(a)? - self.consumo_dp(origen, destino, a)?;
            libre = Banda { arriba: libre.arriba.min(queda.arriba), abajo: libre.abajo.min(queda.abajo) };
        }
        Ok(Banda { arriba: libre.arriba.max(0), abajo: libre.abajo.max(0) })
    }

    /// Hace que el USB 3 del camino deje libre lo que no usa.
    pub(crate) fn ceder_usb3(&mut self, origen: Ad, destino: Ad) -> Result<(), Fallo> {
        match self.usb3_del_paso(origen, destino) {
            Some(id) => self.usb3_ceder(id),
            None => Ok(()),
        }
    }

    pub(crate) fn recuperar_usb3(&mut self, origen: Ad, destino: Ad) {
        let Some(id) = self.usb3_del_paso(origen, destino) else { return };
        let Some(t) = self.tuneles.get(&id) else { return };
        let (o, d) = (t.origen, t.destino);
        let r = self.ancho_libre(o, d, false).and_then(|libre| self.usb3_recuperar(id, libre));
        self.seguir("al devolver su ancho de banda a USB 3", r);
    }

    // --- Enlaces asimétricos ---

    /// Los enrutadores cuyo enlace de subida se cruza entre dos adaptadores.
    fn enlaces_del_paso(&self, origen: Ad, destino: Ad) -> Vec<u32> {
        let paso = self.topo.trayecto(origen, destino);
        paso.into_iter().filter(|a| self.topo.es_subida(*a) && self.topo.ad(*a).es_carril()).map(|a| a.e).collect()
    }

    /// Pasa carriles al sentido que los necesita, donde lo pedido lo justifica.
    pub(crate) fn hacer_asimetrico(&mut self, origen: Ad, destino: Ad, pedido: Banda) -> Result<(), Fallo> {
        if !self.opciones.asimetrico {
            return Ok(());
        }
        let baja = self.hacia_abajo(origen, destino);
        let hondo = if baja { destino.e } else { origen.e };
        let mut dormia = None;
        let mut r = Ok(());
        for e in self.enlaces_del_paso(origen, destino) {
            let sube = self.topo.subida(e);
            let total = match self.consumo_dp(origen, destino, sube) {
                Ok(c) => c + pedido,
                Err(f) => {
                    r = Err(f);
                    break;
                }
            };
            if total.en(!baja) >= ANGOSTO {
                r = Err(Fallo::nuevo(Causa::Lleno, "el otro sentido del enlace no puede quedarse con un carril"));
                break;
            }
            let cual = if baja { ancho::ASIMETRICO_RX } else { ancho::ASIMETRICO_TX };
            if total.en(baja) < UMBRAL || self.topo.enr(e).is_ok_and(|x| x.ancho == cual) {
                continue;
            }
            let puede = self.topo.bajada_hacia(e).is_some_and(|b| self.enlace_asimetrico(b));
            if !puede {
                continue;
            }
            dormia = dormia.or_else(|| Some(self.apagar_clx_hasta_raiz(hondo)));
            r = self.cambiar_ancho(e, cual);
            if r.is_err() {
                break;
            }
        }
        if dormia == Some(true) {
            self.encender_clx(hondo);
        }
        r
    }

    /// Vuelve a repartir los carriles por igual donde ya no hacen falta. Con
    /// `preferido` deja asimétricos los que ya venían así.
    pub(crate) fn hacer_simetrico(&mut self, origen: Ad, destino: Ad, preferido: bool) {
        let baja = self.hacia_abajo(origen, destino);
        let hondo = if baja { destino.e } else { origen.e };
        let mut dormia = None;
        for e in self.enlaces_del_paso(origen, destino) {
            let Ok(x) = self.topo.enr(e) else { continue };
            if x.ancho <= ancho::DOS || x.ido || (preferido && x.ancho_preferido > ancho::DOS) {
                continue;
            }
            match self.consumo_dp(origen, destino, self.topo.subida(e)) {
                Ok(c) if c.en(baja) < UMBRAL => {}
                Ok(_) => continue,
                Err(f) => {
                    self.anotar(format!("sin saber lo que ocupan los monitores no se cambia el enlace: {}", f));
                    break;
                }
            }
            dormia = dormia.or_else(|| Some(self.apagar_clx_hasta_raiz(hondo)));
            let r = self.cambiar_ancho(e, ancho::DOS);
            let sigue = r.is_ok();
            self.seguir("al volver a un enlace simétrico", r);
            if !sigue {
                break;
            }
        }
        if dormia == Some(true) {
            self.encender_clx(hondo);
        }
    }

    fn cambiar_ancho(&mut self, e: u32, cual: u8) -> Result<(), Fallo> {
        self.poner_ancho(e, cual)?;
        let x = self.topo.enr(e)?;
        let (titulo, detalle) = (x.titulo(), Dominio::describir_enlace(x));
        self.anotar(format!("el enlace de {} pasó a {}", titulo, detalle));
        self.novedades.push_back(Novedad::Enlace { titulo, detalle });
        Ok(())
    }

    // --- Grupos ---

    fn grupo(&self, n: u8) -> Option<&Grupo> {
        self.grupos.get(usize::from(n).checked_sub(1)?)
    }

    fn grupo_mut(&mut self, n: u8) -> Option<&mut Grupo> {
        self.grupos.get_mut(usize::from(n).checked_sub(1)?)
    }

    fn poner_grupo(&mut self, entrada: Ad, n: u8) {
        if let Some(g) = self.grupo_mut(n) {
            if !g.miembros.contains(&entrada) {
                g.miembros.push(entrada);
            }
            self.topo.cambiar(entrada, |x| x.grupo = Some(n));
        }
    }

    /// Pone una entrada en el grupo de las que van entre los mismos enrutadores,
    /// o en uno nuevo.
    pub(crate) fn entrar_en_grupo(&mut self, entrada: Ad, salida: Ad) -> Result<(), Fallo> {
        let comun = self
            .tuneles
            .values()
            .filter(|t| t.clase == Clase::Dp && t.origen.e == entrada.e && t.destino.e == salida.e)
            .find_map(|t| self.topo.ad(t.origen).grupo);
        let libre = || self.grupos.iter().position(|g| g.miembros.is_empty()).map(|n| n as u8 + 1);
        match comun.or_else(libre) {
            Some(n) => {
                self.poner_grupo(entrada, n);
                Ok(())
            }
            None => Err(Fallo::nuevo(Causa::Lleno, "no quedan grupos de reparto DisplayPort")),
        }
    }

    /// El de un túnel que ya estaba puesto.
    pub(crate) fn descubrir_grupo(&mut self, entrada: Ad, salida: Ad) {
        if self.dp_reparte(entrada) {
            if let Ok(n @ 1..=7) = self.dp_grupo(entrada) {
                return self.poner_grupo(entrada, n);
            }
        }
        let r = self.entrar_en_grupo(entrada, salida);
        self.seguir("al reconocer un monitor ya conectado", r);
    }

    pub(crate) fn salir_de_grupo(&mut self, entrada: Ad) {
        let Some(n) = self.topo.ad(entrada).grupo else { return };
        self.topo.cambiar(entrada, |x| x.grupo = None);
        self.olvidar_en_grupo(entrada, n);
    }

    fn olvidar_en_grupo(&mut self, entrada: Ad, n: u8) {
        if let Some(g) = self.grupo_mut(n) {
            g.miembros.retain(|a| *a != entrada);
            if g.miembros.is_empty() {
                g.reservado = 0;
                self.quitar_tareas(|t| *t == Tarea::SoltarReserva { grupo: n });
            }
        }
    }

    /// Las entradas de enrutadores que ya no están.
    pub(crate) fn limpiar_grupos(&mut self) {
        for n in 1..=GRUPOS as u8 {
            for a in self.grupo(n).map(|g| g.miembros.clone()).unwrap_or_default() {
                if !self.topo.hay(a.e) {
                    self.olvidar_en_grupo(a, n);
                }
            }
        }
    }

    /// Pasó el tiempo de guardar lo que un grupo devolvió.
    pub(crate) fn soltar_reserva(&mut self, n: u8) {
        let Some(g) = self.grupo_mut(n) else { return };
        let habia = core::mem::take(&mut g.reservado) != 0;
        let primero = g.miembros.first().copied();
        if habia {
            self.estimar_todos();
        }
        let paso = primero.and_then(|a| self.buscar_tunel(Clase::Dp, Some(a), None)).and_then(|id| self.tuneles.get(&id));
        if let Some((o, d)) = paso.map(|t| (t.origen, t.destino)) {
            self.hacer_simetrico(o, d, true);
        }
    }

    // --- Lo que pueden pedir las tarjetas gráficas ---

    /// Vuelve a decirle a cada una cuánto podría pedir.
    pub(crate) fn estimar_todos(&mut self) {
        for n in 1..=GRUPOS as u8 {
            let Some(g) = self.grupo(n).filter(|g| !g.miembros.is_empty()) else { continue };
            let (miembros, reservado) = (g.miembros.clone(), g.reservado);
            let r = self.estimar_grupo(&miembros, reservado);
            self.seguir("al calcular el ancho libre para los monitores", r);
        }
    }

    fn estimar_grupo(&mut self, miembros: &[Ad], reservado: i32) -> Result<(), Fallo> {
        let mut paso = None;
        let mut r = Ok(());
        for a in miembros {
            if !self.dp_reparte(*a) {
                continue;
            }
            let Some(t) = self.buscar_tunel(Clase::Dp, Some(*a), None).and_then(|id| self.tuneles.get(&id)) else { continue };
            let (origen, destino) = (t.origen, t.destino);
            if paso.is_none() {
                self.ceder_usb3(origen, destino)?;
                paso = Some((origen, destino));
            }
            let baja = self.hacia_abajo(origen, destino);
            r = self
                .ancho_libre(origen, destino, true)
                .and_then(|libre| self.dp_estimar(*a, libre.en(baja).saturating_add(reservado)));
            if r.is_err() {
                break;
            }
        }
        if let Some((o, d)) = paso {
            self.recuperar_usb3(o, d);
        }
        r
    }

    /// Una tarjeta gráfica pidió cambiar su ancho.
    pub(crate) fn pedido_ancho(&mut self, entrada: Ad, quedan: u8) {
        if !self.topo.ad(entrada).es(tipo::DP_ENTRADA) {
            return self.anotar(format!("el adaptador {} pide ancho DisplayPort y no es una entrada", entrada.p));
        }
        let Some(id) = self.buscar_tunel(Clase::Dp, Some(entrada), None) else {
            return self.anotar(format!("la entrada DP {} pide ancho y no tiene túnel", entrada.p));
        };
        if !self.dp_reparte(entrada) {
            // La tarjeta apagó el modo: se vuelve a contar lo que negoció.
            if let Some(t) = self.tuneles.get_mut(&id) {
                t.reparto = false;
            }
            return;
        }
        let pedido = match self.dp_pedido(entrada) {
            Ok(Some(p)) => p,
            Ok(None) => return self.estimar_todos(),
            Err(f) => return self.avisar(format!("al leer el ancho que pide la entrada DP {}: {}", entrada.p, f)),
        };
        match self.dar_ancho(id, pedido) {
            Ok(()) => {
                self.anotar(format!("la entrada DP {} pasa a {} Mbit/s", entrada.p, pedido));
                self.estimar_todos();
            }
            // Todavía no termina de encenderse: se repite.
            Err(f) if f.causa == Causa::Suspendido && quedan != 0 => {
                self.en_ms(50, Tarea::PedidoAncho { ad: entrada, quedan: quedan - 1 });
            }
            Err(f) => self.avisar(format!("no se le pudieron dar {} Mbit/s a la entrada DP {}: {}", pedido, entrada.p, f)),
        }
    }

    pub(crate) fn pedido_ancho_nuevo(&mut self, entrada: Ad) {
        self.pedido_ancho(entrada, REPETIR_PEDIDO);
    }

    fn dar_ancho(&mut self, id: u32, pedido: i32) -> Result<(), Fallo> {
        let tenia = self.dp_asignado(id)?;
        let r = self.dar_ancho_desde(id, tenia, pedido);
        if let Err(f) = &r {
            if f.causa != Causa::Ausente {
                // Contestarle lo que ya tenía es la manera de decirle que no.
                let _ = self.dp_dar(id, tenia);
            }
        }
        r
    }

    fn dar_ancho_desde(&mut self, id: u32, tenia: i32, pedido: i32) -> Result<(), Fallo> {
        let t = self.tuneles.get(&id).ok_or_else(|| Fallo::ausente("el túnel DisplayPort"))?;
        let (origen, destino, reparto) = (t.origen, t.destino, t.reparto);
        let baja = self.hacia_abajo(origen, destino);
        let grupo = self.topo.ad(origen).grupo.unwrap_or(0);
        let (tope, redondo) = self.dp_tope(origen)?;
        // El pedido viene redondeado al grano: no es más que el máximo.
        let real = if pedido == redondo { tope } else { pedido };
        if real > redondo {
            return Err(Fallo::nuevo(Causa::Lleno, format!("pide {} Mbit/s y su máximo es {}", pedido, redondo)));
        }
        if real <= tenia {
            let devuelve = tenia.saturating_sub(pedido);
            if reparto && devuelve > 0 {
                if let Some(g) = self.grupo_mut(grupo) {
                    g.reservado = g.reservado.saturating_add(devuelve);
                }
                self.en_ms(RESERVA_MS, Tarea::SoltarReserva { grupo });
            }
            return self.dp_dar(id, pedido);
        }
        self.ceder_usb3(origen, destino)?;
        let r = self.crecer(id, (origen, destino), baja, grupo, real, pedido);
        self.recuperar_usb3(origen, destino);
        r
    }

    fn crecer(&mut self, id: u32, paso: (Ad, Ad), baja: bool, grupo: u8, real: i32, pedido: i32) -> Result<(), Fallo> {
        let (origen, destino) = paso;
        let libre = self.ancho_libre(origen, destino, true)?.en(baja);
        let reservado = self.grupo(grupo).map_or(0, |g| g.reservado);
        if libre.saturating_add(reservado) < real {
            return Err(Fallo::nuevo(Causa::Lleno, format!("hay {} Mbit/s libres", libre.saturating_add(reservado))));
        }
        let hecho = self
            .hacer_asimetrico(origen, destino, Banda::sentido(baja, pedido))
            .and_then(|()| self.dp_dar(id, pedido));
        if let Err(f) = hecho {
            self.hacer_simetrico(origen, destino, true);
            return Err(f);
        }
        if let Some(g) = self.grupo_mut(grupo) {
            g.reservado = (g.reservado - (pedido - libre).max(0)).max(0);
        }
        Ok(())
    }

    // --- Precisión del reloj ---

    /// La que conviene a un enlace: la de v2 si la hay; si no, la que deja dormir
    /// al enlace cuando duerme, y la mejor cuando no.
    pub(crate) fn acordar_tmu(&mut self, e: u32) -> Result<(), Fallo> {
        let r = match self.pedir_tmu(e, ModoTmu::Mejorado) {
            Err(f) if f.causa == Causa::NoSoportado => {
                if self.topo.enr(e)?.clx & crate::clx::CL1 != 0 {
                    let alto = self.topo.todos().any(|(_, x)| x.tmu_pedido == ModoTmu::AltoUnSentido);
                    self.pedir_tmu(e, if alto { ModoTmu::AltoUnSentido } else { ModoTmu::Bajo })
                } else {
                    self.pedir_tmu(e, ModoTmu::AltoDosSentidos)
                }
            }
            r => r,
        };
        match r {
            Err(f) if f.causa == Causa::NoSoportado => self.pedir_tmu(e, ModoTmu::AltoDosSentidos)?,
            r => r?,
        }
        let x = self.topo.enr(e)?;
        if x.tmu == x.tmu_pedido || x.cap_tmu == 0 {
            return Ok(());
        }
        let pedido = x.tmu_pedido;
        self.apagar_tmu(e);
        self.pedir_tmu(e, pedido)?;
        self.tmu_dar_hora(e)?;
        self.encender_tmu(e)
    }

    /// Un monitor necesita más precisión que la de reposo: se sube la de los
    /// primeros enlaces, que es por donde llega la hora a los demás.
    pub(crate) fn afinar_tmu(&mut self) {
        let Some(raiz) = self.topo.raiz else { return };
        for e in self.topo.hijos(raiz) {
            let Some(x) = self.topo.ver(e) else { continue };
            if x.tmu != ModoTmu::Bajo {
                continue;
            }
            let modo = if x.clx & crate::clx::CL1 != 0 { ModoTmu::AltoUnSentido } else { ModoTmu::AltoDosSentidos };
            let r = self.pedir_tmu(e, modo).and_then(|()| self.encender_tmu(e));
            self.seguir("al afinar el reloj para un monitor", r);
        }
    }
}
