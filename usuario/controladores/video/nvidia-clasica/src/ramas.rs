//! DisplayPort MST: un concentrador en un conector y cada monitor en su cabeza,
//! todos en el mismo SOR y el mismo enlace, cada uno en sus ranuras de tiempo.
//!
//! El protocolo con los concentradores es de `pantalla::mst`; aquí está lo de
//! la gráfica: el enlace (se entrena al máximo con el primer monitor y se apaga
//! con el último) y la tabla de ranuras de cada cabeza. El aviso de cambio de
//! tabla (ACT) lo manda el hardware solo. Cada monitor es un conector aparte
//! (`EstadoConector::rama`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::tipos::{EstadoConector, TipoConector};
use controlador::{Causa, Fallo};
use pantalla::enlace::{self, Capacidades, Enlace};
use pantalla::mst::{self, Red};

use crate::bios::dcb::{Salida, TipoSalida};
use crate::bus::CanalAux;
use crate::chip::Chip;
use crate::conectores::Conector;
use crate::dp;
use crate::sor::{self, Sor};
use crate::soporte::Soporte;

/// El ancho por píxel, en 1/16 de bit, con el que se elige el enlace.
const BPP_16: u32 = 24 * 16;

/// Un monitor de una red.
#[derive(Clone, Debug)]
pub struct Rama {
    pub id: u32,
    pub padre: u32,
    pub camino: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Flujo {
    cabeza: u8,
    rama: u32,
    ranuras: u8,
    pbn: u16,
}

/// El enlace que comparten los monitores encendidos de una red.
#[derive(Clone, Copy)]
pub struct Tronco {
    pub enlace: Enlace,
    pub sor: Sor,
    salida: Salida,
}

/// Lo que cuelga de un conector con MST.
struct Concentrador {
    padre: u32,
    red: Red,
    capacidades: Capacidades,
    tronco: Option<Tronco>,
    /// En el orden de sus ranuras.
    flujos: Vec<Flujo>,
}

pub struct Ramas {
    concentradores: Vec<Concentrador>,
    pub lista: Vec<Rama>,
    /// Conectores en los que ya se miró si hay concentrador, hasta que se saquen.
    mirados: Vec<u32>,
    /// El número del próximo conector de una rama; no se repiten.
    siguiente: u32,
}

/// El canal AUX del conector del concentrador.
fn aux_de<'a>(conector: &Conector, s: &Soporte<'a>) -> Result<CanalAux<'a>, Fallo> {
    conector.aux(s.regs, s.chip).ok_or_else(|| Fallo::protocolo("MST sin canal AUX"))
}

/// El PBN y las ranuras de un modo en ese enlace, con `bits` por color.
fn pedido(khz: u32, bits: u8, enlace: &Enlace) -> Result<(u16, u8), Fallo> {
    let pbn = mst::ancho(khz, u32::from(bits) * 3 * 16);
    let ranuras = mst::ranuras(pbn, enlace)
        .ok_or_else(|| Fallo::no_soportado(&format!("{khz} kHz no caben en el enlace MST")))?;
    Ok((pbn, ranuras))
}

/// El PBN que cabe en una ranura de ese enlace.
fn pbn_por_ranura(enlace: &Enlace) -> u32 {
    let ancho = u64::from(enlace.velocidad.simbolo_khz) * u64::from(enlace.carriles);
    (ancho / 54_000) as u32
}

/// Programa las ranuras de una cabeza.
fn cargar(s: &Soporte<'_>, volta: bool, h: u8, desde: u8, f: &Flujo, enlace: &Enlace) {
    let alineado = (u32::from(f.ranuras) * pbn_por_ranura(enlace)).min(0xffff) as u16;
    sor::dp_ranuras(s.regs, volta, h, desde, f.ranuras, f.pbn, alineado);
}

impl Concentrador {
    fn ocupadas(&self) -> u8 {
        self.flujos.iter().map(|f| f.ranuras).fold(0, u8::saturating_add)
    }

    /// La primera ranura del flujo que está en el lugar `n`: la 0 es de la
    /// cabecera.
    fn desde(&self, n: usize) -> u8 {
        self.flujos.iter().take(n).map(|f| f.ranuras).fold(1, u8::saturating_add)
    }

    /// El enlace más ancho que el concentrador y la salida permiten.
    fn maximo(&self, chip: &Chip, salida: &Salida) -> Result<Enlace, Fallo> {
        enlace::candidatos(&self.capacidades, &dp::limites(chip, salida), 1, BPP_16, false)
            .first()
            .copied()
            .ok_or_else(|| Fallo::no_soportado("ningún enlace común con el concentrador"))
    }
}

impl Ramas {
    /// `primero`: el número siguiente al de los conectores de la placa.
    pub fn nuevas(primero: u32) -> Ramas {
        Ramas { concentradores: Vec::new(), lista: Vec::new(), mirados: Vec::new(), siguiente: primero }
    }

    pub fn rama(&self, id: u32) -> Option<&Rama> {
        self.lista.iter().find(|r| r.id == id)
    }

    fn concentrador(&self, padre: u32) -> Option<&Concentrador> {
        self.concentradores.iter().find(|c| c.padre == padre)
    }

    fn del_padre_de(&mut self, rama: u32) -> Result<(usize, Rama), Fallo> {
        let r = self.rama(rama).cloned().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el monitor MST se fue"))?;
        let n = self
            .concentradores
            .iter()
            .position(|c| c.padre == r.padre)
            .ok_or_else(|| Fallo::protocolo("el concentrador MST ya no está"))?;
        Ok((n, r))
    }

    pub fn hay_red(&self, padre: u32) -> bool {
        self.concentrador(padre).is_some()
    }

    pub fn redes(&self) -> Vec<u32> {
        self.concentradores.iter().map(|c| c.padre).collect()
    }

    /// El tronco que ya está entrenado en esa red.
    pub fn tronco(&self, padre: u32) -> Option<Tronco> {
        self.concentrador(padre).and_then(|c| c.tronco)
    }

    /// Si el conector todavía no se miró desde que se enchufó; queda mirado.
    pub fn mirar(&mut self, id: u32) -> bool {
        if self.mirados.contains(&id) {
            return false;
        }
        self.mirados.push(id);
        true
    }

    pub fn olvidar(&mut self, id: u32) {
        self.mirados.retain(|&m| m != id);
    }

    /// Pone el concentrador del conector en MST y suma sus monitores.
    pub fn abrir(&mut self, s: &Soporte<'_>, conector: &Conector, capacidades: Capacidades) -> Result<(), Fallo> {
        let mut aux = aux_de(conector, s)?;
        // Apagado el flujo único, el concentrador puede haber quedado dormido.
        enlace::despertar(&mut aux)?;
        let red = Red::abrir(&mut aux)?;
        let padre = conector.id;
        self.concentradores.push(Concentrador { padre, red, capacidades, tronco: None, flujos: Vec::new() });
        self.repasar(padre);
        Ok(())
    }

    /// Atiende los avisos del concentrador; `true` si cambió lo que cuelga. Los
    /// que se fueron siguen en la lista hasta `repasar`.
    pub fn atender(&mut self, s: &Soporte<'_>, conector: &Conector) -> Result<bool, Fallo> {
        let Some(c) = self.concentradores.iter_mut().find(|c| c.padre == conector.id) else { return Ok(false) };
        c.red.atender(&mut aux_de(conector, s)?)
    }

    /// Las ramas de la red que ya no tienen monitor.
    pub fn idas(&self, padre: u32) -> Vec<u32> {
        let caminos: Vec<&Vec<u8>> = match self.concentrador(padre) {
            Some(c) => c.red.monitores().map(|p| &p.camino).collect(),
            None => Vec::new(),
        };
        self.lista.iter().filter(|r| r.padre == padre && !caminos.contains(&&r.camino)).map(|r| r.id).collect()
    }

    /// Ajusta la lista a los monitores que hay. Antes se apagan las `idas`.
    pub fn repasar(&mut self, padre: u32) {
        let idas = self.idas(padre);
        self.lista.retain(|r| !idas.contains(&r.id));
        let Some(c) = self.concentradores.iter().find(|c| c.padre == padre) else { return };
        for p in c.red.monitores() {
            if !self.lista.iter().any(|r| r.padre == padre && r.camino == p.camino) {
                self.lista.push(Rama { id: self.siguiente, padre, camino: p.camino.clone() });
                self.siguiente = self.siguiente.saturating_add(1);
            }
        }
    }

    /// El concentrador ya no está. Sus flujos se sueltan antes.
    pub fn quitar(&mut self, padre: u32) {
        self.concentradores.retain(|c| c.padre != padre);
        self.lista.retain(|r| r.padre != padre);
    }

    /// Vuelve el conector a un solo flujo y quita sus monitores. No se vuelve a
    /// abrir hasta que se saque y se enchufe.
    pub fn cerrar(&mut self, s: &Soporte<'_>, conector: &Conector) -> Result<(), Fallo> {
        let Some(n) = self.concentradores.iter().position(|c| c.padre == conector.id) else { return Ok(()) };
        let c = self.concentradores.remove(n);
        self.lista.retain(|r| r.padre != conector.id);
        c.red.cerrar(&mut aux_de(conector, s)?)
    }

    /// Al despertar los concentradores no recuerdan nada.
    pub fn olvidar_todo(&mut self) {
        self.concentradores.clear();
        self.mirados.clear();
    }

    pub fn edid(&mut self, s: &Soporte<'_>, conector: &Conector, rama: u32) -> Result<Vec<u8>, Fallo> {
        let (n, r) = self.del_padre_de(rama)?;
        self.concentradores[n].red.edid(&mut aux_de(conector, s)?, &r.camino)
    }

    /// Los estados de las ramas de la red.
    pub fn estados(&self) -> impl Iterator<Item = EstadoConector> + '_ {
        self.lista.iter().map(|r| EstadoConector {
            id: r.id,
            tipo: TipoConector::DisplayPort,
            conectado: true,
            rama: Some((r.padre, r.camino.clone())),
            brillo: false,
        })
    }

    /// Una transacción I²C con el monitor de una rama.
    #[allow(clippy::too_many_arguments)]
    pub fn i2c(
        &mut self,
        s: &Soporte<'_>,
        conector: &Conector,
        rama: u32,
        direccion: u8,
        escribir: &[u8],
        leer: &mut [u8],
    ) -> Result<(), Fallo> {
        let (n, r) = self.del_padre_de(rama)?;
        self.concentradores[n].red.i2c(&mut aux_de(conector, s)?, &r.camino, direccion, escribir, leer)
    }

    /// Si los modos de `pedidos` (rama, reloj, bits por color) caben a la vez en
    /// el enlace.
    pub fn comprobar(&self, chip: &Chip, conector: &Conector, pedidos: &[(u32, u32, u8)]) -> Result<(), Fallo> {
        let c = self.concentrador(conector.id).ok_or_else(|| Fallo::protocolo("el concentrador MST ya no está"))?;
        let salida = conector.salida(TipoSalida::Dp).ok_or_else(|| Fallo::protocolo("MST sin salida DisplayPort"))?;
        let enlace = match c.tronco {
            Some(t) => t.enlace,
            None => c.maximo(chip, salida)?,
        };
        let mut total = 0u32;
        for &(_, khz, bits) in pedidos {
            total += u32::from(pedido(khz, bits, &enlace)?.1);
        }
        if total > u32::from(mst::RANURAS) {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("esos monitores piden {total} ranuras y el enlace MST da 63"),
            ));
        }
        Ok(())
    }

    /// Le da a la cabeza `h` sus ranuras, antes de conectarla. El enlace se
    /// entrena si es la primera.
    #[allow(clippy::too_many_arguments)]
    pub fn encender(
        &mut self,
        s: &mut Soporte<'_>,
        volta: bool,
        conector: &Conector,
        rama: u32,
        sor: Sor,
        h: u8,
        khz: u32,
        bits: u8,
    ) -> Result<(), Fallo> {
        let (n, r) = self.del_padre_de(rama)?;
        let salida = *conector.salida(TipoSalida::Dp).ok_or_else(|| Fallo::protocolo("MST sin salida DisplayPort"))?;
        if self.concentradores[n].tronco.is_none() {
            // Con 1 kHz el primer candidato es el enlace más ancho.
            let (enlace, _) = dp::encender(s, conector, &salida, sor, h, 1, 8, true)?;
            self.concentradores[n].tronco = Some(Tronco { enlace, sor, salida });
        }
        let r = self.cargar_flujo(s, volta, conector, n, &r, h, khz, bits);
        // Si el primero no entró, el enlace no queda encendido.
        if r.is_err()
            && self.concentradores[n].flujos.is_empty()
            && let Some(t) = self.concentradores[n].tronco.take()
        {
            let avisos = dp::apagar(s, conector, &t.salida, t.sor, h);
            s.avisos.extend(avisos);
        }
        r
    }

    /// Las ranuras del monitor `r` en la cabeza `h`, con el enlace ya entrenado.
    #[allow(clippy::too_many_arguments)]
    fn cargar_flujo(
        &mut self,
        s: &mut Soporte<'_>,
        volta: bool,
        conector: &Conector,
        n: usize,
        r: &Rama,
        h: u8,
        khz: u32,
        bits: u8,
    ) -> Result<(), Fallo> {
        let c = &mut self.concentradores[n];
        let tronco = c.tronco.ok_or_else(|| Fallo::protocolo("MST sin enlace"))?;
        let (pbn, ranuras) = pedido(khz, bits, &tronco.enlace)?;
        if u32::from(c.ocupadas()) + u32::from(ranuras) > u32::from(mst::RANURAS) {
            return Err(Fallo::no_soportado("no quedan ranuras en el enlace MST"));
        }
        let mut aux = aux_de(conector, s)?;
        c.red.energia(&mut aux, &r.camino, true)?;
        let flujo = Flujo { cabeza: h, rama: r.id, ranuras, pbn };
        let desde = c.desde(c.flujos.len());
        // El canal de cada flujo es el de su cabeza, de 1 en adelante.
        mst::repartir(&mut aux, h + 1, desde, ranuras)?;
        cargar(s, volta, h, desde, &flujo, &tronco.enlace);
        c.flujos.push(flujo);
        Ok(())
    }

    /// Con la cabeza ya conectada: se espera a que el concentrador vea el cambio
    /// y se reserva el ancho en todo el camino.
    pub fn confirmar(&mut self, s: &Soporte<'_>, conector: &Conector, rama: u32) -> Result<(), Fallo> {
        let (n, r) = self.del_padre_de(rama)?;
        let c = &mut self.concentradores[n];
        let Some(f) = c.flujos.iter().find(|f| f.rama == rama).copied() else { return Ok(()) };
        let mut aux = aux_de(conector, s)?;
        mst::esperar_cambio(&mut aux)?;
        c.red.reservar_camino(&mut aux, &r.camino, f.cabeza + 1, f.pbn, true)
    }

    /// Suelta el ancho reservado, antes de desconectar la cabeza. Que el
    /// concentrador no conteste (porque se fue) no impide apagar.
    pub fn soltar_antes(&mut self, s: &mut Soporte<'_>, conector: &Conector, rama: u32) {
        let Ok((n, r)) = self.del_padre_de(rama) else { return };
        let c = &mut self.concentradores[n];
        let Some(f) = c.flujos.iter().find(|f| f.rama == rama).copied() else { return };
        let Ok(mut aux) = aux_de(conector, s) else { return };
        if let Err(e) = c.red.reservar_camino(&mut aux, &r.camino, f.cabeza + 1, 0, false) {
            s.avisos.push(format!("MST: no soltó el ancho: {}", e.texto));
        }
    }

    /// Con la cabeza ya desconectada: se quitan sus ranuras, las de las
    /// siguientes se corren, y sin ninguna se apaga el enlace.
    pub fn soltar_despues(&mut self, s: &mut Soporte<'_>, volta: bool, conector: &Conector, rama: u32) {
        let Ok((n, r)) = self.del_padre_de(rama) else { return };
        let c = &mut self.concentradores[n];
        let Some(lugar) = c.flujos.iter().position(|f| f.rama == rama) else { return };
        let desde = c.desde(lugar);
        let flujo = c.flujos.remove(lugar);
        let Some(tronco) = c.tronco else { return };
        sor::dp_ranuras(s.regs, volta, flujo.cabeza, 0, 0, 0, 0);
        for (i, f) in c.flujos.iter().enumerate().skip(lugar) {
            cargar(s, volta, f.cabeza, c.desde(i), f, &tronco.enlace);
        }
        let hecho = aux_de(conector, s).ok().map(|mut aux| {
            let repartido = mst::repartir(&mut aux, flujo.cabeza + 1, desde, 0);
            let visto = mst::esperar_cambio(&mut aux);
            let apagado = c.red.energia(&mut aux, &r.camino, false);
            [repartido, visto, apagado]
        });
        for e in hecho.into_iter().flatten().filter_map(Result::err) {
            s.avisos.push(format!("MST: al quitar un monitor: {}", e.texto));
        }
        if c.flujos.is_empty() {
            c.tronco = None;
            let avisos = dp::apagar(s, conector, &tronco.salida, tronco.sor, flujo.cabeza);
            s.avisos.extend(avisos);
        }
    }

    /// Si el enlace compartido se cayó, se entrena otra vez y se vuelven a
    /// cargar las ranuras. `true` si hizo falta.
    pub fn reentrenar(&mut self, s: &mut Soporte<'_>, volta: bool, conector: &Conector) -> Result<bool, Fallo> {
        let Some(c) = self.concentradores.iter_mut().find(|c| c.padre == conector.id) else { return Ok(false) };
        let (Some(tronco), Some(h)) = (c.tronco, c.flujos.first().map(|f| f.cabeza)) else { return Ok(false) };
        if dp::sano(s, conector, &tronco.enlace) {
            return Ok(false);
        }
        let (enlace, _) = dp::encender(s, conector, &tronco.salida, tronco.sor, h, 1, 8, true)?;
        c.tronco = Some(Tronco { enlace, ..tronco });
        let mut aux = aux_de(conector, s)?;
        for (i, f) in c.flujos.iter().enumerate() {
            let desde = c.desde(i);
            cargar(s, volta, f.cabeza, desde, f, &enlace);
            mst::repartir(&mut aux, f.cabeza + 1, desde, f.ranuras)?;
        }
        mst::esperar_cambio(&mut aux)?;
        Ok(true)
    }

    pub fn describir(&self) -> Vec<String> {
        self.concentradores
            .iter()
            .map(|c| format!("MST en el conector {}: {}; {} ranuras ocupadas", c.padre, c.red.describir(), c.ocupadas()))
            .collect()
    }
}
