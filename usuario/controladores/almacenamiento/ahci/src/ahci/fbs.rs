//! Varios aparatos de un multiplicador a la vez («FIS-based switching»).
//!
//! El puerto trabaja así solo mientras dura una tanda con pedidos grandes de dos
//! o más aparatos; al terminar vuelve a como lo dejó `abrir`. Todo lo demás (un
//! disco directo, los registros del multiplicador, los reinicios) no lo ve.
//!
//! Con FBS el controlador guarda los FIS de cada aparato en su propio trozo, así
//! que hace falta otra área de FIS recibidos, de 16 × 256 bytes. Las ranuras se
//! reparten entre los aparatos y, antes de mandar las de uno, se dice cuál es.
//!
//! Un error se trata como los demás: se sale de FBS, se reinicia el puerto con su
//! multiplicador y los pedidos se repiten enteros, de a uno.

use super::*;

/// `CAP`: algún puerto sabe hacerlo; `PxCMD`: este.
const CAP_FBS: u32 = 1 << 16;
const CMD_FBSCP: u32 = 1 << 22;
/// `PxFBS` y sus bits.
const FBS: usize = 0x40;
const EN: u32 = 1 << 0;
/// Un error que es de un solo aparato, el de los bits 19:16.
const SDE: u32 = 1 << 2;
const DEV: u32 = 8;

const BYTES_AREA: u64 = 16 * 256;
/// Pedidos menores no pagan detener el puerto dos veces.
const MINIMO: u64 = 256 * 1024;
/// Con tantas tandas falladas, ese puerto sigue de a un aparato.
const MAX_FALLOS: u32 = 3;

/// El área de FIS recibidos de un puerto en FBS.
struct Area {
    _memoria: Memoria,
    _fijacion: Fijacion,
    bus: u64,
}

impl Area {
    fn nueva(comp: &Compartido) -> Result<Area, String> {
        let mal = |que: &str, e: Error| format!("{}: {} ({:?})", que, e.nombre(), e);
        let memoria = Memoria::contigua(&comp.dominio, BYTES_AREA, 0).map_err(|e| mal("MemoriaContigua", e))?;
        let mut direcciones = [0u64; 1];
        let fijacion = comp
            .dominio
            .fijar(&memoria, 0, BYTES_AREA, mapeo::LEER | mapeo::ESCRIBIR, nv::interfaz::FIJAR_CONTIGUO, &mut direcciones)
            .map_err(|e| mal("DominioFijar", e))?;
        let bus = direcciones[0];
        if !comp.s64a && bus + BYTES_AREA > 1 << 32 {
            return Err(format!("el controlador no llega a {:#x}", bus));
        }
        Ok(Area { _memoria: memoria, _fijacion: fijacion, bus })
    }
}

struct Puesto {
    numero: u32,
    /// `None`: no se pudo, y no se insiste.
    area: Option<Area>,
    fallos: u32,
}

/// Una lectura o escritura de una unidad.
pub struct Pedido {
    pub unidad: u32,
    pub escribir: bool,
    pub lba: u64,
    pub sectores: u64,
    pub forzar: bool,
    pub tramos: Vec<Tramo>,
}

/// Un pedido en una tanda.
struct Parte<'a> {
    /// Su puerto en la lista del controlador.
    i: usize,
    /// Su lugar en la lista de pedidos.
    k: usize,
    pedido: &'a Pedido,
    hecho: u64,
}

/// Lo de FBS de un controlador.
#[derive(Default)]
pub struct Conmutador {
    puestos: Vec<Puesto>,
}

/// Si los pedidos de esa unidad pueden esperar a los de otras de su multiplicador.
pub fn puede(c: &Controlador, unidad: u32) -> bool {
    c.puertos.iter().any(|p| p.unidad == unidad && p.pmp.is_some() && p.sabe_fbs())
}

impl Conmutador {
    /// Hace juntos los que convenga. Devuelve cuáles quedaron hechos; los demás hay
    /// que hacerlos por el camino de siempre.
    pub fn hacer(&mut self, c: &mut Controlador, pedidos: &[Pedido]) -> Vec<bool> {
        let mut hechos = vec![false; pedidos.len()];
        let mut partes: Vec<Parte<'_>> = Vec::new();
        for (k, pedido) in pedidos.iter().enumerate() {
            let Some(i) = c.puertos.iter().position(|p| p.unidad == pedido.unidad) else { continue };
            // Dos de la misma unidad van en su orden, no a la vez.
            if c.puertos[i].cabe_en_fbs(pedido) && !partes.iter().any(|x| x.i == i) {
                partes.push(Parte { i, k, pedido, hecho: 0 });
            }
        }
        while let Some(numero) = partes.first().map(|x| c.puertos[x.i].numero) {
            let (mut suyas, otras): (Vec<_>, Vec<_>) = partes.into_iter().partition(|x| c.puertos[x.i].numero == numero);
            partes = otras;
            if suyas.len() > 1 && self.tanda(c, numero, &mut suyas) {
                for x in &suyas {
                    hechos[x.k] = true;
                    let p = &mut c.puertos[x.i];
                    if x.pedido.escribir {
                        p.sectores_escritos += x.pedido.sectores;
                        p.sucio = true;
                    } else {
                        p.sectores_leidos += x.pedido.sectores;
                    }
                }
            }
        }
        hechos
    }

    fn puesto(&mut self, comp: &Compartido, numero: u32) -> (&mut Puesto, Option<String>) {
        let mut nota = None;
        let i = self.puestos.iter().position(|p| p.numero == numero).unwrap_or_else(|| {
            let area = Area::nueva(comp).map_err(|e| nota = Some(format!("sin memoria para FBS, sus aparatos van de a uno: {}", e))).ok();
            self.puestos.push(Puesto { numero, area, fallos: 0 });
            self.puestos.len() - 1
        });
        (&mut self.puestos[i], nota)
    }

    /// `true` si todo quedó hecho.
    fn tanda(&mut self, c: &mut Controlador, numero: u32, partes: &mut [Parte<'_>]) -> bool {
        let comp = c.comp.clone();
        let primero = partes[0].i;
        let (puesto, nota) = self.puesto(&comp, numero);
        if let Some(n) = nota {
            c.puertos[primero].anotar(n);
        }
        let Some(area) = &puesto.area else { return false };
        let fin = match c.puertos[primero].entrar_en_fbs(area.bus) {
            Ok(()) => correr_juntas(&mut c.puertos, area.bus, partes),
            Err(e) => Err(e),
        };
        let salio = c.puertos[primero].salir_de_fbs();
        let detalle = match (fin, salio) {
            (Ok(()), true) => return true,
            (Ok(()), false) => String::from("el puerto no volvió a arrancar al dejar FBS"),
            (Err(e), _) => e,
        };
        puesto.fallos += 1;
        // Un puerto que no se detuvo todavía puede escribir en el área.
        if puesto.fallos >= MAX_FALLOS && salio {
            puesto.area = None;
        }
        let p = &mut c.puertos[primero];
        p.errores += 1;
        p.fallo_completo(format!("con varios aparatos a la vez: {}", detalle));
        // Si no se recupera queda caído, y cada pedido lo vuelve a intentar.
        let _ = p.recuperar(&detalle);
        false
    }
}

impl PuertoSata {
    fn sabe_fbs(&self) -> bool {
        self.comp.rarezas.forzar_fbs || self.comp.cap & CAP_FBS != 0 && self.rd(preg::CMD) & CMD_FBSCP != 0
    }

    /// Lo que `transferir` rechazaría o tendría que recuperar va por ahí.
    fn cabe_en_fbs(&self, x: &Pedido) -> bool {
        let tam = u64::from(self.tamano_sector());
        self.pmp.is_some()
            && self.sabe_fbs()
            && self.usable()
            && !self.caido
            && x.sectores.saturating_mul(tam) >= MINIMO
            && x.lba.checked_add(x.sectores).is_some_and(|f| f <= self.sectores())
            && (self.comp.s64a || x.tramos.iter().all(|t| t.bus.saturating_add(t.largo) <= 1 << 32))
    }

    fn arranco(&self) -> bool {
        esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || {
            let c = self.rd(preg::CMD);
            c & cmd::FR != 0 && c & cmd::CR != 0
        })
    }

    fn poner_fis(&self, bus: u64) {
        self.wr(preg::FB, bus as u32);
        self.wr(preg::FBU, (bus >> 32) as u32);
    }

    /// `FB` y `PxFBS.EN` solo se cambian con el puerto detenido.
    fn entrar_en_fbs(&self, area: u64) -> Result<(), String> {
        if let Some(que) = self.configuracion_perdida() {
            return Err(format!("el controlador perdió su configuración ({})", que));
        }
        if !self.detener(true) {
            return Err(format!("el puerto no se detuvo para usar FBS: {}", self.detalle_registros()));
        }
        self.poner_fis(area);
        self.wr(FBS, EN);
        if self.rd(FBS) & EN == 0 {
            return Err(String::from("el puerto dice que sabe FBS y no lo enciende"));
        }
        self.limpiar_estados();
        self.arrancar();
        if self.arranco() { Ok(()) } else { Err(format!("el puerto no arrancó con FBS: {}", self.detalle_registros())) }
    }

    /// Como lo dejó `dar_memoria_y_arrancar`.
    fn salir_de_fbs(&self) -> bool {
        let quieto = self.detener(true);
        self.wr(FBS, 0);
        if let Some((_, fis)) = self.direcciones_programadas() {
            self.poner_fis(fis);
        }
        self.limpiar_estados();
        self.arrancar();
        quieto && self.arranco()
    }

    /// Espera las ranuras de `mascara`.
    fn esperar_juntas(&self, mascara: u32, area: u64) -> Result<(), String> {
        let n = self.numero as usize;
        let detalle = |que: &str| format!("{} con {:#010x} en curso (FBS={:#010x}): {}", que, mascara, self.rd(FBS), self.detalle_registros());
        let inicio = Instante::ahora();
        let fin = inicio.mas(LIMITE_ORDEN);
        loop {
            self.atender();
            let vistos = self.comp.pendiente[n].load(Ordering::SeqCst);
            // Uno reiniciado deja `CI` en 0: no es que terminara.
            let fbs = self.rd(FBS);
            let suya = u64::from(self.rd(preg::FB)) | u64::from(self.rd(preg::FBU)) << 32;
            if self.comp.mmio.leer(reg::GHC) & ghc::AE == 0 || fbs == u32::MAX || fbs & EN == 0 || suya != area {
                return Err(detalle("el controlador perdió su configuración"));
            }
            if vistos & self.comp.fatales != 0 || fbs & SDE != 0 || self.rd(preg::CMD) & cmd::ST == 0 {
                return Err(detalle("error del puerto"));
            }
            if (self.rd(preg::CI) | self.rd(preg::SACT)) & mascara == 0 {
                fence(Ordering::SeqCst);
                return Ok(());
            }
            if fin.vencido() {
                return Err(detalle("plazo vencido"));
            }
            self.esperar_algo(inicio)?;
        }
    }
}

/// Hace todas las partes, llenando las ranuras por turno.
fn correr_juntas(puertos: &mut [PuertoSata], area: u64, partes: &mut [Parte<'_>]) -> Result<(), String> {
    let primero = partes[0].i;
    let ranuras = RANURAS.min(puertos[primero].comp.ranuras);
    while partes.iter().any(|x| x.hecho < x.pedido.sectores) {
        // De cada parte, sus ranuras y los sectores que llevan.
        let mut van = vec![(0u32, 0u64); partes.len()];
        let mut turno = 0;
        for ranura in 0..ranuras {
            let toca = (0..partes.len()).map(|n| (turno + n) % partes.len()).find(|&j| {
                let (x, (mascara, sectores)) = (&partes[j], van[j]);
                let p = &puertos[x.i];
                // Con NCQ la ranura es la etiqueta, y no puede pasar de su cola.
                x.hecho + sectores < x.pedido.sectores && if p.ncq { ranura < p.profundidad } else { mascara == 0 }
            });
            let Some(j) = toca else { continue };
            turno = j + 1;
            let x = &partes[j];
            let p = &puertos[x.i];
            let tam = u64::from(p.tamano_sector());
            let desde = x.hecho + van[j].1;
            let largo = (x.pedido.sectores - desde).min(p.maximo_por_orden());
            let (prd, bytes) = PuertoSata::armar_prd(&x.pedido.tramos, desde * tam, largo * tam);
            let s = bytes / tam;
            if s == 0 {
                return Err(format!("{}: los tramos de DMA no cubren el pedido", p.nombre()));
            }
            let o = p.orden_de_datos(x.pedido.escribir, x.pedido.lba + desde, s as u32, prd, ranura, x.pedido.forzar);
            p.poner_orden(ranura, &o).map_err(|f| f.que)?;
            van[j].0 |= 1 << ranura;
            van[j].1 += s;
        }
        fence(Ordering::SeqCst);
        let mut todas = 0;
        for (x, &(mascara, _)) in partes.iter().zip(&van).filter(|(_, v)| v.0 != 0) {
            let p = &puertos[x.i];
            if p.ncq {
                p.wr(preg::SACT, mascara);
            }
            p.wr(FBS, EN | u32::from(p.pmp.unwrap_or(0)) << DEV);
            p.wr(preg::CI, mascara);
            todas |= mascara;
        }
        puertos[primero].esperar_juntas(todas, area)?;
        for (x, (mascara, sectores)) in partes.iter_mut().zip(van) {
            x.hecho += sectores;
            puertos[x.i].comandos += u64::from(mascara.count_ones());
        }
    }
    Ok(())
}
