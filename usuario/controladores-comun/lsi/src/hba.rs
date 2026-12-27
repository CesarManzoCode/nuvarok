//! `Hba`: una controladora SCSI entera como `ControladorAlmacenamiento`.
//!
//! Cada destino (y cada LUN suyo) es una unidad. Una orden ocupa una ficha del
//! adaptador hasta que este la da por terminada; las repeticiones usan la misma.
//! Una orden que no contesta sube de escalón: abortarla, reiniciar la unidad,
//! reiniciar el destino y, al final, la controladora entera, que devuelve todas
//! las fichas y repite lo que se llevó.
//!
//! La ficha 0 es de las órdenes propias (reconocer, salud, vaciar al dormir),
//! que se esperan donde se mandan.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::eprintln;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{
    Ahorro, CambioUnidad, ClaseFallo, Contadores, ControladorAlmacenamiento, Datos, FalloOrden, IdUnidad, InfoUnidad, Limites, Novedades,
    Orden, Que, Reanudacion, Respuesta, Sentido, Terminada, TipoUnidad, estado, sabe,
};
use controlador::pci::{Coherente, Dma, Tramo};
use controlador::{Causa, Fallo, espera};
use scsi::unidad::PLAZO_LARGO_MS;
use scsi::{Accion, Comando, Ejecutor, Rarezas, Resultado, Traslado, UnidadScsi, cdb, datos};

use crate::{Adaptador, Clase, Destino, Fin, Gestion, Peticion};

/// Fichas que se usan como mucho, aunque el adaptador dé más.
const MAX_FICHAS: u16 = 256;
/// Bytes del búfer de las órdenes propias.
const BYTES_INTERNO: usize = 64 * 1024;
/// Página de cada ficha para lo que una orden manda y no trae el servicio.
const BYTES_PARAMETROS: usize = 4096;
/// Rangos de UNMAP que caben en esa página.
const MAX_RANGOS: u32 = ((BYTES_PARAMETROS - 8) / 16) as u32;
/// Veces que se repite una orden que se llevó un reinicio o un fallo de enlace.
const MAX_REPETICIONES: u32 = 3;
/// Lo que se le da a un aborto o a un reinicio para devolver la orden.
const PLAZO_ESCALON: Duracion = Duracion::desde_s(10);
/// Cada cuánto se comprueba el firmware y se pregunta por los medios.
const CADA_REVISION: Duracion = Duracion::desde_s(2);
/// Fallos que se guardan por unidad.
const MAX_REGISTRO: usize = 32;

/// Lo del adaptador y lo que necesitan las órdenes propias.
struct Nucleo<A: Adaptador> {
    adaptador: A,
    interno: Coherente,
    /// Terminadas que aparecieron mientras se esperaba una propia.
    apartadas: Vec<Fin>,
    /// Hubo un reinicio entero: las fichas en curso se perdieron.
    reiniciada: bool,
    ausente: bool,
}

impl<A: Adaptador> Nucleo<A> {
    fn reiniciar(&mut self, motivo: &str) -> Result<(), Fallo> {
        self.adaptador.anotar(format!("reinicio de la controladora: {}", motivo));
        eprintln!("disco: reinicio de la controladora: {}", motivo);
        // Lo que hubiera terminado antes del reinicio vale.
        self.adaptador.recoger(&mut self.apartadas);
        self.reiniciada = true;
        let fin = self.adaptador.reiniciar();
        if let Err(f) = &fin {
            self.ausente = true;
            self.adaptador.anotar(format!("el reinicio falló: {}", f));
            eprintln!("disco: el reinicio de la controladora falló: {}", f);
        }
        fin
    }

    /// Espera la ficha 0 hasta `plazo`.
    fn esperar_propia(&mut self, plazo: Duracion) -> Option<Fin> {
        let hasta = Instante::ahora().mas(plazo);
        let mut pausa = 20;
        let mut llegados = Vec::new();
        loop {
            self.adaptador.recoger(&mut llegados);
            let mut propia = None;
            for f in llegados.drain(..) {
                if f.ficha == 0 {
                    propia = Some(f);
                } else {
                    self.apartadas.push(f);
                }
            }
            if propia.is_some() || hasta.vencido() {
                return propia;
            }
            espera::pausa_us(pausa);
            pausa = (pausa * 2).min(2000);
        }
    }

    /// Manda una orden propia con `largo` bytes del búfer y la espera.
    fn propia(&mut self, destino: (u32, Clase, u64), cdb: &[u8], largo: usize, sentido: Sentido, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        if self.ausente {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la controladora ya no responde"));
        }
        let (asa, clase, lun) = destino;
        let tramo = [Tramo { bus: self.interno.bus(), largo }];
        let tramos: &[Tramo] = if largo == 0 { &[] } else { &tramo };
        let sentido = if largo == 0 { Sentido::Ninguno } else { sentido };
        controlador::pci::dma::publicar();
        self.adaptador.enviar(0, &Peticion { asa, clase, lun, cdb, tramos, largo: largo as u32, sentido })?;
        self.adaptador.empujar();
        if let Some(f) = self.esperar_propia(Duracion::desde_ms(u64::from(plazo_ms))) {
            controlador::pci::dma::recoger();
            return f.resultado;
        }
        // No se puede soltar el búfer mientras el aparato pueda escribirlo.
        let vencida = format!("la orden {:#04x} no contestó en {} ms", cdb.first().copied().unwrap_or(0), plazo_ms);
        for g in [Gestion::AbortarOrden { ficha: 0, asa, lun }, Gestion::ReiniciarDestino { asa }] {
            if let Err(f) = self.adaptador.gestionar(g) {
                self.adaptador.anotar(format!("{}: {:?} falló: {}", vencida, g, f));
            }
            if self.esperar_propia(PLAZO_ESCALON).is_some() {
                return Err(FalloOrden::nuevo(ClaseFallo::Plazo, vencida));
            }
        }
        if let Err(f) = self.reiniciar(&vencida) {
            return Err(FalloOrden::nuevo(ClaseFallo::Ausente, format!("{}; {}", vencida, f)));
        }
        Err(FalloOrden::nuevo(ClaseFallo::Plazo, vencida))
    }
}

/// Las órdenes propias a un LUN, como las pide la biblioteca `scsi`.
struct Propias<'a, A: Adaptador> {
    nucleo: &'a mut Nucleo<A>,
    destino: (u32, Clase, u64),
}

impl<A: Adaptador> Ejecutor for Propias<'_, A> {
    fn ejecutar(&mut self, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let (largo, sentido) = match &datos {
            Traslado::Ninguno => (0, Sentido::Ninguno),
            Traslado::Leer(b) => (b.len(), Sentido::DelAparato),
            Traslado::Escribir(b) => (b.len(), Sentido::AlAparato),
        };
        if largo > BYTES_INTERNO {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("una orden propia de {} bytes", largo)));
        }
        match &datos {
            Traslado::Escribir(b) => self.nucleo.interno.copiar_a(0, b),
            _ => self.nucleo.interno.poner_cero(0, largo),
        }
        let r = self.nucleo.propia(self.destino, cdb, largo, sentido, plazo_ms)?;
        if let Traslado::Leer(b) = datos {
            self.nucleo.interno.copiar_de(0, b);
        }
        Ok(r)
    }
}

struct Unidad {
    id: IdUnidad,
    destino: Destino,
    lun: u64,
    scsi: UnidadScsi,
    /// Ya no está en la lista: se retira cuando no le quede nada en curso.
    retirada: Option<String>,
    /// Ya se pidió al firmware que devuelva lo que tenía en curso.
    vaciada: bool,
    contadores: Contadores,
    registro: Vec<String>,
}

impl Unidad {
    fn hacia(&self) -> (u32, Clase, u64) {
        (self.destino.asa, self.destino.clase, self.lun)
    }

    fn anotar(&mut self, linea: String) {
        if self.registro.len() >= MAX_REGISTRO {
            self.registro.remove(0);
        }
        self.registro.push(linea);
    }

    /// La información con lo que sabe la controladora por encima de lo que dice
    /// el disco.
    fn info(&self) -> InfoUnidad {
        let mut info = self.scsi.info.clone();
        info.estado |= self.destino.estado;
        info
    }
}

/// En qué está una ficha.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fase {
    /// El adaptador la tiene.
    Mandada,
    /// Espera para volver a mandarse.
    Esperando,
}

struct EnCurso {
    orden: Orden,
    comando: Comando,
    fase: Fase,
    /// Se mandó un arranque del motor en su lugar.
    arrancando: bool,
    intento: u32,
    repeticiones: u32,
    /// Escalón de recuperación al que llegó.
    escalon: u8,
    cancelada: bool,
    /// Plazo en el adaptador, o desde cuándo se puede repetir.
    cuando: Instante,
}

pub struct Hba<A: Adaptador> {
    // Primero: al soltarse aquieta al aparato antes de que se suelte la memoria.
    nucleo: Nucleo<A>,
    parametros: Coherente,
    dma: Dma,
    unidades: Vec<Unidad>,
    fichas: Vec<Option<EnCurso>>,
    siguiente: IdUnidad,
    novedades: Novedades,
    suspendido: bool,
    revisar_en: Instante,
    vencimientos: VecDeque<u16>,
}

impl<A: Adaptador> Hba<A> {
    /// Toma un adaptador ya iniciado y reconoce lo que tiene.
    pub fn nuevo(adaptador: A) -> Result<Box<Hba<A>>, Fallo> {
        let dma = adaptador.dma();
        let fichas = adaptador.fichas().min(MAX_FICHAS);
        if fichas < 2 {
            return Err(Fallo::protocolo(format!("la controladora solo admite {} órdenes a la vez", fichas)));
        }
        let interno = dma.coherente(BYTES_INTERNO)?;
        let parametros = dma.coherente(usize::from(fichas) * BYTES_PARAMETROS)?;
        let mut hba = Box::new(Hba {
            nucleo: Nucleo { adaptador, interno, apartadas: Vec::new(), reiniciada: false, ausente: false },
            parametros,
            dma,
            unidades: Vec::new(),
            fichas: (0..fichas).map(|_| None).collect(),
            siguiente: 1,
            novedades: Novedades::default(),
            suspendido: false,
            revisar_en: Instante::ahora(),
            vencimientos: VecDeque::new(),
        });
        hba.actualizar();
        Ok(hba)
    }

    // --- Unidades ------------------------------------------------------------

    /// Vuelve a pedir los destinos y pone al día las unidades.
    fn actualizar(&mut self) {
        let destinos = match self.nucleo.adaptador.destinos() {
            Ok(d) => d,
            Err(f) => {
                self.nucleo.adaptador.anotar(format!("no se pudo listar los discos: {}", f));
                eprintln!("disco: no se pudo listar los discos: {}", f);
                return;
            }
        };
        // Las que siguen toman el asa nueva; las que no, se retiran.
        for u in &mut self.unidades {
            if u.retirada.is_some() {
                continue;
            }
            match destinos.iter().find(|d| d.clave == u.destino.clave && d.clase == u.destino.clase) {
                Some(d) => {
                    let antes = (u.destino.estado, u.destino.notas.clone());
                    u.destino = d.clone();
                    if antes != (u.destino.estado, u.destino.notas.clone()) {
                        let mut info = u.info();
                        info.notas.extend(u.destino.notas.iter().cloned());
                        self.novedades.cambios.push(CambioUnidad::Cambio { id: u.id, info: Box::new(info) });
                    }
                }
                None => u.retirada = Some(String::from("el disco se quitó")),
            }
        }
        self.retirar();
        for d in destinos {
            if self.unidades.iter().any(|u| u.retirada.is_none() && u.destino.clave == d.clave && u.destino.clase == d.clase) {
                continue;
            }
            for lun in self.luns(&d) {
                self.reconocer(&d, lun);
            }
        }
    }

    /// Los LUN de un destino.
    fn luns(&mut self, d: &Destino) -> Vec<u64> {
        if !d.varios_lun {
            return alloc::vec![0];
        }
        let mut propias = Propias { nucleo: &mut self.nucleo, destino: (d.asa, d.clase, 0) };
        match scsi::unidad::pedir(&mut propias, "REPORT LUNS", cdb::listar_luns(4096), 4096) {
            Ok(b) => {
                let lista = datos::luns(&b);
                if lista.is_empty() { alloc::vec![0] } else { lista }
            }
            Err(_) => alloc::vec![0],
        }
    }

    fn limites(&self, clase: Clase) -> Limites {
        let a = self.nucleo.adaptador.alcance(clase);
        Limites {
            sectores: (a.bytes / 512).max(1),
            tramos: a.tramos,
            bytes_tramo: a.bytes_tramo,
            alineacion: 4,
            frontera: 0,
            // Un NVMe tras la controladora pide las reglas de página de su PRP.
            sin_huecos: if clase == Clase::Nvme { 4096 } else { 0 },
            profundidad: a.por_unidad.max(1),
        }
    }

    fn reconocer(&mut self, d: &Destino, lun: u64) {
        let base = InfoUnidad {
            transporte: d.transporte,
            lugar: controlador::familias::almacenamiento::Lugar { unidad: lun, ..d.lugar },
            velocidad: d.velocidad,
            identificador: d.identificador.clone(),
            tamano_sector: 512,
            tamano_fisico: 512,
            limites: self.limites(d.clase),
            aviso: self.nucleo.adaptador.aviso(),
            cola: u32::from(self.nucleo.adaptador.fichas().min(MAX_FICHAS)),
            sabe: sabe::ENCHUFABLE | sabe::COLA,
            ..InfoUnidad::default()
        };
        let rarezas = Rarezas { sin_ata: d.clase != Clase::Fisico, ..Rarezas::default() };
        let mut propias = Propias { nucleo: &mut self.nucleo, destino: (d.asa, d.clase, lun) };
        let mut s = match UnidadScsi::descubrir(&mut propias, base, rarezas, 0) {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(f) => {
                let texto = format!("no se pudo reconocer el disco {:#018x} LUN {:#x}: {}", d.clave, lun, f);
                eprintln!("disco: {}", texto);
                self.nucleo.adaptador.anotar(texto);
                return;
            }
        };
        let bytes = self.nucleo.adaptador.alcance(d.clase).bytes;
        s.info.limites.sectores = s.info.limites.sectores.min((bytes / s.info.tamano_sector.max(1)).max(1));
        s.info.descarte.rangos = s.info.descarte.rangos.min(MAX_RANGOS);
        s.info.notas.extend(d.notas.iter().cloned());
        let id = self.siguiente;
        self.siguiente = self.siguiente.wrapping_add(1).max(1);
        let u = Unidad { id, destino: d.clone(), lun, scsi: s, retirada: None, vaciada: false, contadores: Contadores::default(), registro: Vec::new() };
        self.novedades.cambios.push(CambioUnidad::Nueva { id, info: Box::new(u.info()) });
        self.unidades.push(u);
    }

    /// Termina lo que espera de las que se van y suelta las que ya no tienen
    /// nada en el aparato.
    fn retirar(&mut self) {
        let mut i = 0;
        while i < self.unidades.len() {
            let Some(motivo) = self.unidades[i].retirada.clone() else {
                i += 1;
                continue;
            };
            let id = self.unidades[i].id;
            let asa = self.unidades[i].destino.asa;
            let mut mandadas = false;
            for ficha in 0..self.fichas.len() {
                match self.fichas[ficha].as_ref().filter(|c| c.orden.unidad == id).map(|c| c.fase) {
                    Some(Fase::Esperando) => self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Ausente, motivo.clone()))),
                    Some(Fase::Mandada) => mandadas = true,
                    None => {}
                }
            }
            if mandadas {
                // Que el firmware las devuelva; `revisar` vuelve a intentarlo.
                if !core::mem::replace(&mut self.unidades[i].vaciada, true)
                    && let Err(f) = self.nucleo.adaptador.gestionar(Gestion::ReiniciarDestino { asa })
                {
                    self.unidades[i].anotar(format!("no se pudo vaciar un disco quitado: {}", f));
                }
                i += 1;
                continue;
            }
            self.unidades.remove(i);
            if !self.unidades.iter().any(|u| u.destino.asa == asa) {
                self.nucleo.adaptador.olvidar(asa);
            }
            self.novedades.cambios.push(CambioUnidad::Retirada { id, motivo });
        }
    }

    // --- Órdenes -------------------------------------------------------------

    fn terminar(&mut self, ficha: usize, resultado: Result<Respuesta, FalloOrden>) {
        let Some(c) = self.fichas.get_mut(ficha).and_then(Option::take) else { return };
        if let Some(u) = self.unidades.iter_mut().find(|u| u.id == c.orden.unidad) {
            match &resultado {
                Ok(_) => match c.orden.que {
                    Que::Leer { sectores, .. } => u.contadores.sectores_leidos = u.contadores.sectores_leidos.saturating_add(u64::from(sectores)),
                    Que::Escribir { sectores, .. } => {
                        u.contadores.sectores_escritos = u.contadores.sectores_escritos.saturating_add(u64::from(sectores));
                    }
                    _ => {}
                },
                Err(f) => {
                    u.contadores.errores = u.contadores.errores.saturating_add(1);
                    u.anotar(format!("{}: {}", c.orden.que.nombre(), f));
                }
            }
        }
        self.novedades.terminadas.push(Terminada { id: c.orden.id, resultado, datos: c.orden.datos });
    }

    /// Manda (o repite) lo que tiene la ficha.
    fn mandar(&mut self, ficha: usize) {
        let Some(c) = self.fichas.get_mut(ficha).and_then(Option::as_mut) else { return };
        let Some(u) = self.unidades.iter().find(|u| u.id == c.orden.unidad) else {
            self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")));
            return;
        };
        let pagina = ficha * BYTES_PARAMETROS;
        let propio;
        let (cdb_bytes, tramos, largo, sentido, plazo_ms): (scsi::Cdb, &[Tramo], usize, Sentido, u32) = if c.arrancando {
            (cdb::arrancar(true, false), &[], 0, Sentido::Ninguno, PLAZO_LARGO_MS)
        } else if !c.comando.parametros.is_empty() {
            let n = c.comando.parametros.len();
            self.parametros.copiar_a(pagina, &c.comando.parametros);
            propio = [Tramo { bus: self.parametros.bus_en(pagina), largo: n }];
            (c.comando.cdb, &propio, n, c.comando.direccion, c.comando.plazo_ms)
        } else {
            let tramos: &[Tramo] = match &c.orden.datos {
                Datos::Dma(t) if c.comando.direccion != Sentido::Ninguno => t,
                _ => &[],
            };
            let largo = if tramos.is_empty() { 0 } else { c.orden.datos.largo() };
            (c.comando.cdb, tramos, largo, c.comando.direccion, c.comando.plazo_ms)
        };
        let plazo_ms = if c.orden.plazo_ms != 0 { c.orden.plazo_ms } else { plazo_ms };
        let (asa, clase, lun) = u.hacia();
        controlador::pci::dma::publicar();
        let peticion = Peticion { asa, clase, lun, cdb: &cdb_bytes, tramos, largo: largo as u32, sentido };
        c.fase = Fase::Mandada;
        c.escalon = 0;
        c.cuando = Instante::ahora().mas(Duracion::desde_ms(u64::from(plazo_ms)));
        if let Err(f) = self.nucleo.adaptador.enviar(ficha as u16, &peticion) {
            self.terminar(ficha, Err(f));
        }
    }

    /// Lo que se hace con una terminada del adaptador.
    fn concluir(&mut self, fin: Fin) {
        let ficha = usize::from(fin.ficha);
        let Some(c) = self.fichas.get_mut(ficha).and_then(Option::as_mut) else { return };
        if c.fase != Fase::Mandada {
            return;
        }
        controlador::pci::dma::recoger();
        if c.cancelada {
            let f = FalloOrden::nuevo(ClaseFallo::Cancelada, "se canceló la orden");
            // Si alcanzó a terminar bien, vale lo hecho.
            if !matches!(&fin.resultado, Ok(r) if r.estado == scsi::estado::BIEN) {
                self.terminar(ficha, Err(f));
                return;
            }
        }
        if c.escalon != 0 && !matches!(&fin.resultado, Ok(r) if r.estado == scsi::estado::BIEN) {
            let f = FalloOrden::nuevo(ClaseFallo::Plazo, format!("no contestó a tiempo y hubo que recuperarla (escalón {})", c.escalon));
            self.terminar(ficha, Err(f));
            return;
        }
        if c.arrancando {
            c.arrancando = false;
            c.intento = c.intento.saturating_add(1);
            self.mandar(ficha);
            return;
        }
        match fin.resultado {
            Ok(r) => {
                let largo = if c.comando.parametros.is_empty() { c.orden.datos.largo() } else { c.comando.parametros.len() };
                let largo = if c.comando.direccion == Sentido::Ninguno { 0 } else { u32::try_from(largo).unwrap_or(u32::MAX) };
                let Some(u) = self.unidades.iter_mut().find(|u| u.id == c.orden.unidad) else {
                    self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la unidad ya no está")));
                    return;
                };
                match u.scsi.interpretar(&c.orden.que, &r, largo, c.intento) {
                    Accion::Terminar(resultado) => self.terminar(ficha, resultado),
                    Accion::Reintentar { tras_ms } => {
                        u.contadores.reintentos = u.contadores.reintentos.saturating_add(1);
                        c.intento = c.intento.saturating_add(1);
                        c.fase = Fase::Esperando;
                        c.cuando = Instante::ahora().mas(Duracion::desde_ms(u64::from(tras_ms)));
                    }
                    Accion::Arrancar => {
                        c.arrancando = true;
                        self.mandar(ficha);
                    }
                }
            }
            Err(f) => {
                let repetible = matches!(f.clase, ClaseFallo::Enlace | ClaseFallo::Cancelada | ClaseFallo::NoLista);
                if repetible && c.repeticiones < MAX_REPETICIONES {
                    c.repeticiones += 1;
                    c.fase = Fase::Esperando;
                    c.cuando = Instante::ahora().mas(Duracion::desde_ms(100));
                } else {
                    self.terminar(ficha, Err(f));
                }
            }
        }
    }

    /// Tras un reinicio entero: lo mandado se perdió y se repite con las asas nuevas.
    fn tras_reinicio(&mut self) {
        self.nucleo.reiniciada = false;
        let apartadas = core::mem::take(&mut self.nucleo.apartadas);
        // Las perdidas se apuntan antes de concluir, que puede volver a mandar.
        let perdidas: Vec<usize> = (0..self.fichas.len())
            .filter(|&n| self.fichas[n].as_ref().is_some_and(|c| c.fase == Fase::Mandada) && !apartadas.iter().any(|f| usize::from(f.ficha) == n))
            .collect();
        for f in apartadas {
            self.concluir(f);
        }
        for ficha in perdidas {
            let Some(c) = self.fichas[ficha].as_mut() else { continue };
            if let Some(u) = self.unidades.iter_mut().find(|u| u.id == c.orden.unidad) {
                u.contadores.recuperaciones = u.contadores.recuperaciones.saturating_add(1);
            }
            let culpable = c.escalon != 0;
            if self.nucleo.ausente {
                self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la controladora no volvió del reinicio")));
            } else if culpable || c.repeticiones >= MAX_REPETICIONES {
                self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Plazo, "hubo que reiniciar la controladora y no se repite más")));
            } else {
                c.repeticiones += 1;
                c.arrancando = false;
                c.fase = Fase::Esperando;
                c.cuando = Instante::ahora();
            }
        }
        if self.nucleo.ausente {
            for u in &mut self.unidades {
                u.retirada = Some(String::from("la controladora ya no responde"));
            }
            for ficha in 0..self.fichas.len() {
                self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Ausente, "la controladora ya no responde")));
            }
            self.retirar();
        } else {
            self.actualizar();
        }
    }

    /// Recoge, concluye y repite lo que ya puede.
    fn avanzar(&mut self) {
        let mut fines = core::mem::take(&mut self.nucleo.apartadas);
        self.nucleo.adaptador.recoger(&mut fines);
        for f in fines {
            self.concluir(f);
        }
        if self.nucleo.reiniciada {
            self.tras_reinicio();
        }
        let ahora = Instante::ahora();
        let mut mandadas = false;
        for ficha in 0..self.fichas.len() {
            if self.fichas[ficha].as_ref().is_some_and(|c| c.fase == Fase::Esperando && c.cuando <= ahora) {
                self.mandar(ficha);
                mandadas = true;
            }
        }
        if mandadas {
            self.nucleo.adaptador.empujar();
        }
    }

    /// Sube un escalón a las órdenes que no contestaron.
    fn vencer(&mut self) {
        let ahora = Instante::ahora();
        self.vencimientos.clear();
        for (ficha, c) in self.fichas.iter().enumerate() {
            if c.as_ref().is_some_and(|c| c.fase == Fase::Mandada && c.cuando <= ahora) {
                self.vencimientos.push_back(ficha as u16);
            }
        }
        while let Some(ficha) = self.vencimientos.pop_front() {
            let Some(c) = self.fichas.get_mut(usize::from(ficha)).and_then(Option::as_mut) else { continue };
            let Some(u) = self.unidades.iter_mut().find(|u| u.id == c.orden.unidad) else { continue };
            c.escalon = c.escalon.saturating_add(1);
            c.cuando = Instante::ahora().mas(PLAZO_ESCALON);
            let (asa, _, lun) = u.hacia();
            let gestion = match c.escalon {
                1 => Gestion::AbortarOrden { ficha, asa, lun },
                2 => Gestion::ReiniciarUnidad { asa, lun },
                3 => Gestion::ReiniciarDestino { asa },
                _ => {
                    let motivo = format!("la orden {} de la ficha {} no vuelve ni reiniciando el destino", c.orden.que.nombre(), ficha);
                    u.anotar(motivo.clone());
                    let _ = self.nucleo.reiniciar(&motivo);
                    return;
                }
            };
            u.anotar(format!("la orden {} no contesta: {:?}", c.orden.que.nombre(), gestion));
            u.contadores.recuperaciones = u.contadores.recuperaciones.saturating_add(1);
            if let Err(f) = self.nucleo.adaptador.gestionar(gestion) {
                u.anotar(format!("{:?}: {}", gestion, f));
                // Sin respuesta a la gestión no tiene caso esperar el escalón.
                c.cuando = Instante::ahora();
            }
        }
    }

    fn revisar_medios(&mut self) {
        for u in &mut self.unidades {
            if u.retirada.is_some() || !u.scsi.info.sabe(sabe::REMOVIBLE) || u.scsi.info.tipo == TipoUnidad::Cinta {
                continue;
            }
            let destino = u.hacia();
            let mut propias = Propias { nucleo: &mut self.nucleo, destino };
            if !matches!(u.scsi.medio_cambio(&mut propias), Ok(true)) {
                continue;
            }
            match u.scsi.revisar_medio(&mut propias) {
                Ok(true) => self.novedades.cambios.push(CambioUnidad::Cambio { id: u.id, info: Box::new(u.info()) }),
                Ok(false) => {}
                Err(f) => u.anotar(format!("no se pudo reconocer el medio: {}", f)),
            }
        }
    }

    /// Una orden propia sin datos a la unidad `i`, con sus reintentos de atención.
    fn sin_datos(&mut self, i: usize, orden: scsi::Cdb, que: &str) -> Result<(), FalloOrden> {
        let Some(u) = self.unidades.get(i) else { return Ok(()) };
        let destino = u.hacia();
        let mut ultimo = None;
        for _ in 0..3 {
            let r = self.nucleo.propia(destino, &orden, 0, Sentido::Ninguno, PLAZO_LARGO_MS)?;
            if r.estado == scsi::estado::BIEN {
                return Ok(());
            }
            ultimo = Some(scsi::unidad::fallo_de(que, &r));
        }
        match ultimo {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }

    fn en_curso(&self) -> usize {
        self.fichas.iter().filter(|f| f.is_some()).count()
    }

    fn vaciar_todas(&mut self, hecho: &mut Vec<String>) {
        for i in 0..self.unidades.len() {
            if self.unidades[i].retirada.is_some() || !self.unidades[i].scsi.info.sabe(sabe::VACIAR) {
                continue;
            }
            let id = self.unidades[i].id;
            let texto = match self.sin_datos(i, cdb::vaciar(), "SYNCHRONIZE CACHE") {
                Ok(()) => format!("unidad {}: caché de escritura llevada al medio", id),
                Err(f) => {
                    eprintln!("disco: unidad {}: no se pudo vaciar la caché antes de dormir: {}", id, f);
                    format!("unidad {}: el vaciado de la caché falló: {}", id, f)
                }
            };
            hecho.push(texto);
        }
    }
}

impl<A: Adaptador> Comun for Hba<A> {
    fn describir(&self) -> String {
        let mut t = self.nucleo.adaptador.describir();
        for u in &self.unidades {
            let i = &u.scsi.info;
            t.push_str(&format!(
                "\nunidad {}: {} {} {} ({}, dirección {:#018x}, LUN {:#x}), {} sectores de {}{}",
                u.id,
                i.fabricante,
                i.modelo,
                i.serie,
                i.transporte.nombre(),
                u.destino.clave,
                u.lun,
                i.sectores,
                i.tamano_sector,
                if u.info().esta(estado::DEGRADADA) { ", degradada" } else { "" },
            ));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.nucleo.adaptador.diario()
    }

    fn ausente(&self) -> bool {
        self.nucleo.ausente || self.nucleo.adaptador.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        // Se espera lo que esté en curso; lo que no vuelve, sube de escalón.
        let limite = Instante::ahora().mas(Duracion::desde_s(90));
        while self.en_curso() != 0 && !limite.vencido() && !self.nucleo.ausente {
            self.avanzar();
            self.vencer();
            espera::pausa_us(500);
        }
        if self.en_curso() != 0 {
            hecho.push(format!("quedaban {} órdenes sin terminar", self.en_curso()));
            for ficha in 0..self.fichas.len() {
                self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Suspendido, "se suspendió sin que terminara")));
            }
        }
        self.vaciar_todas(&mut hecho);
        self.suspendido = true;
        hecho.extend(self.nucleo.adaptador.detener());
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let r = match self.nucleo.adaptador.reanudar() {
            Ok(r) => r,
            Err(f) => {
                self.nucleo.ausente = true;
                return Err(f);
            }
        };
        self.suspendido = false;
        self.nucleo.reiniciada = false;
        self.nucleo.apartadas.clear();
        self.actualizar();
        Ok(r)
    }
}

impl<A: Adaptador> ControladorAlmacenamiento for Hba<A> {
    fn dma(&self) -> Option<Dma> {
        Some(self.dma.clone())
    }

    fn encolar(&mut self, orden: Orden) -> Result<(), Orden> {
        let fallar = |h: &mut Hba<A>, orden: Orden, f: FalloOrden| {
            h.novedades.terminadas.push(Terminada { id: orden.id, resultado: Err(f), datos: orden.datos });
            Ok(())
        };
        if self.suspendido {
            return fallar(self, orden, FalloOrden::nuevo(ClaseFallo::Suspendido, "la controladora está suspendida"));
        }
        if self.nucleo.ausente {
            return fallar(self, orden, FalloOrden::nuevo(ClaseFallo::Ausente, "la controladora ya no responde"));
        }
        let Some(i) = self.unidades.iter().position(|u| u.id == orden.unidad && u.retirada.is_none()) else {
            let f = FalloOrden::nuevo(ClaseFallo::Ausente, format!("la unidad {} ya no está", orden.unidad));
            return fallar(self, orden, f);
        };
        self.unidades[i].contadores.ordenes = self.unidades[i].contadores.ordenes.saturating_add(1);
        if matches!(orden.que, Que::Salud) {
            let destino = self.unidades[i].hacia();
            let mut propias = Propias { nucleo: &mut self.nucleo, destino };
            let resultado = self.unidades[i].scsi.salud(&mut propias).map(|s| Respuesta::Salud(Box::new(s)));
            self.novedades.terminadas.push(Terminada { id: orden.id, resultado, datos: orden.datos });
            return Ok(());
        }
        let comando = match self.unidades[i].scsi.traducir(&orden.que) {
            Ok(Some(c)) => c,
            Ok(None) => {
                self.novedades.terminadas.push(Terminada { id: orden.id, resultado: Ok(Respuesta::Nada), datos: orden.datos });
                return Ok(());
            }
            Err(f) => return fallar(self, orden, f),
        };
        if matches!(orden.datos, Datos::Bytes(_)) {
            return fallar(self, orden, FalloOrden::nuevo(ClaseFallo::Argumento, "esta controladora quiere los datos en memoria de DMA"));
        }
        if comando.parametros.len() > BYTES_PARAMETROS {
            let f = FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} bytes de parámetros", comando.parametros.len()));
            return fallar(self, orden, f);
        }
        // La ficha 0 es de las órdenes propias.
        let Some(ficha) = (1..self.fichas.len()).find(|&f| self.fichas[f].is_none()) else { return Err(orden) };
        self.fichas[ficha] = Some(EnCurso {
            orden,
            comando,
            fase: Fase::Esperando,
            arrancando: false,
            intento: 0,
            repeticiones: 0,
            escalon: 0,
            cancelada: false,
            cuando: Instante::ahora(),
        });
        self.mandar(ficha);
        Ok(())
    }

    fn empujar(&mut self) {
        self.nucleo.adaptador.empujar();
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) {
        if self.suspendido {
            return;
        }
        self.avanzar();
        if self.nucleo.adaptador.cambiaron() {
            self.actualizar();
        }
    }

    fn revisar(&mut self) {
        if self.suspendido || self.nucleo.ausente {
            return;
        }
        self.avanzar();
        self.vencer();
        if self.nucleo.reiniciada {
            return;
        }
        if self.revisar_en.vencido() {
            self.revisar_en = Instante::ahora().mas(CADA_REVISION);
            if let Err(f) = self.nucleo.adaptador.sano() {
                let _ = self.nucleo.reiniciar(&format!("{}", f));
                return;
            }
            self.revisar_medios();
        }
        if self.nucleo.adaptador.cambiaron() {
            self.actualizar();
        } else {
            self.retirar();
        }
    }

    fn espera_ms(&self) -> u32 {
        if self.en_curso() != 0 { 50 } else { 1000 }
    }

    fn novedades(&mut self) -> Novedades {
        // Se pide tras cada llamada: aquí se ve un reinicio que hizo cualquiera.
        if self.nucleo.reiniciada {
            self.tras_reinicio();
        }
        core::mem::take(&mut self.novedades)
    }

    fn cancelar(&mut self, id: u64) -> Result<(), Fallo> {
        let Some(ficha) = self.fichas.iter().position(|f| f.as_ref().is_some_and(|c| c.orden.id == id)) else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la orden {} no está en curso", id)));
        };
        let Some(c) = self.fichas[ficha].as_mut() else { return Ok(()) };
        if c.fase == Fase::Esperando {
            self.terminar(ficha, Err(FalloOrden::nuevo(ClaseFallo::Cancelada, "se canceló la orden")));
            return Ok(());
        }
        c.cancelada = true;
        let unidad = c.orden.unidad;
        let Some((asa, _, lun)) = self.unidades.iter().find(|u| u.id == unidad).map(Unidad::hacia) else { return Ok(()) };
        self.nucleo.adaptador.gestionar(Gestion::AbortarOrden { ficha: ficha as u16, asa, lun })
    }

    fn reiniciar_unidad(&mut self, id: IdUnidad) -> Result<(), Fallo> {
        let (asa, _, lun) = self.unidades.iter().find(|u| u.id == id).map(Unidad::hacia).ok_or_else(|| Fallo::ausente("la unidad"))?;
        self.nucleo.adaptador.gestionar(Gestion::ReiniciarUnidad { asa, lun })
    }

    /// Las condiciones de energía de START STOP UNIT; `ComoEstaba` devuelve el
    /// mando a los relojes del disco (LU_CONTROL).
    fn ahorrar(&mut self, id: IdUnidad, cuanto: Ahorro) -> Result<(), Fallo> {
        let i = self.unidades.iter().position(|u| u.id == id).ok_or_else(|| Fallo::ausente("la unidad"))?;
        if self.unidades[i].destino.clase != Clase::Fisico || self.unidades[i].scsi.info.tipo != TipoUnidad::Disco {
            return Err(Fallo::no_soportado("el ahorro de energía de un volumen o de algo que no es un disco"));
        }
        let fallo = |f: FalloOrden| {
            let causa = if f.clase == ClaseFallo::NoSoportado { Causa::NoSoportado } else { Causa::Rechazado };
            Fallo::nuevo(causa, f.texto)
        };
        let orden = match cuanto {
            Ahorro::ComoEstaba => cdb::energia(7),
            Ahorro::Ninguno => cdb::energia(1),
            Ahorro::Medio => cdb::energia(2),
            Ahorro::Maximo => cdb::energia(3),
            Ahorro::DormirYa => {
                if self.unidades[i].scsi.info.sabe(sabe::VACIAR) {
                    self.sin_datos(i, cdb::vaciar(), "SYNCHRONIZE CACHE").map_err(fallo)?;
                }
                cdb::arrancar(false, false)
            }
        };
        self.sin_datos(i, orden, "START STOP UNIT").map_err(fallo)
    }

    fn buscar(&mut self) -> Result<(), Fallo> {
        self.actualizar();
        Ok(())
    }

    fn contadores(&self, id: IdUnidad) -> Contadores {
        self.unidades.iter().find(|u| u.id == id).map_or_else(Contadores::default, |u| u.contadores.clone())
    }

    fn registro(&self, id: IdUnidad) -> Vec<String> {
        self.unidades.iter().find(|u| u.id == id).map(|u| u.registro.clone()).unwrap_or_default()
    }
}
