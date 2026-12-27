//! Las secuencias que llevan una salida de un estado a otro: encenderla,
//! cambiar su modo, poner sus planos y apagarla.

use alloc::boxed::Box;
use alloc::format;

use biblioteca as nv;

use controlador::fallo::{Causa, Fallo};
use controlador::familias::video::{EnPantalla, TipoSenal};
use pantalla::enlace::Transmisor;
use pantalla::{edid, enlace, mst};

use crate::chip::Chip;
use crate::enchufe::Enchufe;
use crate::estado::{FlujoMst, Pantalla, PlanoPuesto};
use crate::marcas::{self, Latencias, PLANOS, Pedido, Reparto, Salto, Superficie};
use crate::mmio::Mmio;
use crate::plataforma::{Plataforma, sin_reloj};
use crate::salida::{self, Enlazador, PedidoFuncion, Senalizacion};
use crate::{audio, color, demanda, dp2, dsc, panel, paquetes, pcon, planos, pozos, psr, tiempos, vrr};

pub struct Hw {
    pub mmio: Mmio,
    pub chip: Chip,
    pub plataforma: Box<dyn Plataforma>,
    latencias: Option<Latencias>,
    salto: Salto,
    /// Las tuberías que quedan encendidas con el cambio en curso (un bit cada una).
    activas: u8,
    /// Qué tuberías dejan que la memoria cambie de frecuencia.
    salto_ok: u8,
}

/// El número del transcodificador (A = 0); `None` es el de eDP.
pub fn numero(trans: u32) -> Option<u8> {
    (trans != tiempos::TRANS_EDP).then(|| ((trans - tiempos::TRANS_A) >> 12) as u8)
}

/// Bits por píxel en dieciseisavos, tres colores de `bits`.
pub fn bpp_16(p: &Pantalla) -> u32 {
    u32::from(p.bits) * 3 * 16
}

/// Las ranuras de tiempo que ocupa el flujo de `p`: de 64 sin MST ni 128b/132b
/// son todas.
fn ranuras_de(p: &Pantalla, e: &enlace::Enlace) -> u8 {
    match &p.mst {
        Some(f) => f.ranuras,
        None if dp2::es_uhbr(e) => dp2::ranuras(e, p.modo.reloj_khz, bpp_cable(p)).min(64) as u8,
        None => 64,
    }
}

/// Los bits por píxel que viajan: comprimidos si hay DSC.
fn bpp_cable(p: &Pantalla) -> u32 {
    p.dsc.as_ref().map_or_else(|| bpp_16(p), |c| u32::from(c.parametros.bpp_16))
}

/// El reloj del puerto TMDS: el de píxel, más si va con más de 8 bits.
pub fn reloj_tmds_khz(p: &Pantalla) -> u32 {
    (u64::from(p.modo.reloj_khz) * u64::from(p.bits) / 8) as u32
}

impl Hw {
    pub fn nuevo(mmio: Mmio, chip: Chip, plataforma: Box<dyn Plataforma>) -> Hw {
        let salto = Salto::nuevo(&mmio, &chip);
        Hw { mmio, chip, plataforma, latencias: None, salto, activas: 0, salto_ok: 0 }
    }

    fn latencias(&mut self) -> Result<Latencias, Fallo> {
        match self.latencias {
            Some(l) => Ok(l),
            None => {
                let l = marcas::latencias(&self.mmio, &self.chip)?;
                self.latencias = Some(l);
                Ok(l)
            }
        }
    }

    /// Cómo queda el búfer de pantalla de `p` entre sus planos.
    fn reparto(&mut self, p: &Pantalla) -> Result<Reparto, Fallo> {
        let l = self.latencias()?;
        let chip = self.chip;
        let de = |ancho: u32, alto: u32, cpp: u32| marcas::calcular(&chip, &l, Superficie { ancho, alto, cpp }, p.modo.h_total, p.modo.reloj_khz);
        let plano = |x: Option<PlanoPuesto>| x.map(|x| de(x.plano.ancho, x.plano.alto, x.plano.formato.bytes())).transpose();
        let mut pedido = Pedido::default();
        let disponibles = chip.planos(p.tuberia);
        for (n, puesto) in p.planos() {
            if puesto.is_some() && usize::from(n) >= disponibles {
                return Err(Fallo::no_soportado(&format!("el plano superpuesto {} (la tubería {} tiene {disponibles} planos)", n - 1, p.tuberia)));
            }
            if let Some(hueco) = pedido.planos.get_mut(usize::from(n)) {
                *hueco = plano(puesto)?;
            }
        }
        pedido.cursor = p.puntero.map(|c| de(c.lado, c.lado, 4)).transpose()?;
        let sola = self.activas.count_ones() <= 1;
        marcas::repartir(&chip, p.parte, &pedido, sola)
    }

    /// Antes de cambiar qué pantallas hay: la memoria queda quieta y el búfer
    /// de pantalla sin unir. `activas`: las tuberías que quedarán encendidas.
    pub fn preparar(&mut self, activas: u8) -> Result<(), Fallo> {
        if activas != self.activas {
            self.salto.permitir(&self.mmio, &self.chip, false)?;
            self.salto_ok = 0;
        }
        self.activas = activas;
        Ok(())
    }

    /// Después de un cambio: lo que se le pide al controlador de energía y, si
    /// todas las tuberías lo aguantan, que la memoria vuelva a ahorrar.
    pub fn acabar(&mut self, pantallas: &[Pantalla]) -> Result<(), Fallo> {
        let cdclk_mhz = pozos::reloj_pantalla_khz(&self.mmio, &self.chip).map_or(0, |k| k / 1000);
        let ddi_mhz = pantallas.iter().map(|p| p.enlace.map_or_else(|| reloj_tmds_khz(p), |l| dp2::simbolo_khz(&l)) / 1000).max().unwrap_or(0);
        let porciones_dbuf = if pantallas.len() > 1 { 2 } else { 1 };
        let uso = demanda::Uso { tuberias: pantallas.len() as u32, porciones_dbuf, puertos: pantallas.len() as u32, ddi_mhz, cdclk_mhz };
        demanda::pedir(&self.mmio, &self.chip, &uso)?;
        let permitir = !pantallas.is_empty() && pantallas.iter().all(|p| self.salto_ok & 1 << p.tuberia != 0);
        self.salto.permitir(&self.mmio, &self.chip, permitir)
    }

    /// Al despertar no queda nada de la memoria ni del búfer.
    pub fn olvidar(&mut self) {
        self.salto.olvidar();
        self.latencias = None;
        self.salto_ok = 0;
        self.activas = 0;
    }

    /// Que los planos de `p` entran en su parte del búfer de pantalla, sin tocar
    /// nada; `activas`, las tuberías del plan.
    pub fn caben(&mut self, p: &Pantalla, activas: u8) -> Result<(), Fallo> {
        let antes = self.activas;
        self.activas = activas;
        let r = self.reparto(p).map(|_| ());
        self.activas = antes;
        r
    }

    /// Pone los planos, el puntero, el color y el escalador de `p`. Entran juntos
    /// en el próximo blanqueo.
    pub fn planos(&mut self, p: &Pantalla) -> Result<(), Fallo> {
        self.activas |= 1 << p.tuberia;
        let reparto = self.reparto(p)?;
        self.salto_ok = self.salto_ok & !(1 << p.tuberia) | u8::from(reparto.salto) << p.tuberia;
        let (m, chip, t) = (&self.mmio, &self.chip, p.tuberia);
        marcas::encender_porciones(m, chip, p.parte)?;
        marcas::bus(m, chip, self.activas);
        marcas::tiempo_de_linea(m, t, p.modo.h_total, p.modo.reloj_khz);
        let con_salto = reparto.salto && self.activas & !self.salto_ok == 0;
        marcas::programar(m, chip, t, p.parte, &reparto, con_salto, chip.planos(t));
        color::programar(m, chip, t, p.matriz.as_ref(), p.gama.as_ref());
        color::profundidad(m, chip, t, p.bits, p.hdr.is_some());
        let escala = p.origen != (p.modo.ancho, p.modo.alto);
        planos::escalar(m, t, escala.then_some(EnPantalla { x: 0, y: 0, ancho: p.modo.ancho, alto: p.modo.alto }));
        match p.puntero {
            Some(c) => {
                planos::cursor(m, t, c.lado, c.direccion)?;
                planos::mover_cursor(m, t, p.puntero_en.0.saturating_sub(c.punta.0 as i32), p.puntero_en.1.saturating_sub(c.punta.1 as i32));
            }
            None => planos::quitar_cursor(m, t),
        }
        for (n, puesto) in p.planos() {
            if usize::from(n) >= chip.planos(t).min(PLANOS) {
                break;
            }
            match puesto {
                Some(x) if !p.en_negro => planos::escribir(m, chip, t, n, &x.plano)?,
                _ => planos::apagar(m, t, n),
            }
        }
        self.hay_imagen(p);
        Ok(())
    }

    /// Algo cambió en lo que se ve: el panel vuelve a recibirlo y, con
    /// frecuencia variable, el cuadro en curso termina.
    pub fn hay_imagen(&self, p: &Pantalla) {
        if p.autorrefresco.is_some() {
            psr::despertar(&self.mmio, p.tuberia);
        }
        if p.variable.is_some() {
            vrr::empujar(&self.mmio, &self.chip, p.trans);
        }
    }

    fn quitar_planos(&self, p: &Pantalla) {
        planos::quitar_cursor(&self.mmio, p.tuberia);
        for n in 0..self.chip.planos(p.tuberia) as u8 {
            planos::apagar(&self.mmio, p.tuberia, n);
        }
        // Con la tubería parada no hay blanqueo que esperar.
        let _ = tiempos::esperar_cuadro(&self.mmio, p.tuberia);
    }

    /// Apaga el autorrefresco y la frecuencia variable, que van antes que la
    /// tubería.
    pub fn quietar(&self, p: &Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        let m = &self.mmio;
        if let Some(tipo) = p.autorrefresco {
            match e.con_aux(m, |a| psr::apagar(m, p.trans, tipo, Some(a))) {
                Some(r) => r?,
                None => psr::apagar(m, p.trans, tipo, None)?,
            }
        }
        if p.variable.is_some() {
            vrr::apagar(m, &self.chip, p.trans, &p.modo)?;
        }
        Ok(())
    }

    /// Deja la pantalla sin imagen. Un puerto que no se sabe volver a arrancar
    /// queda en negro con su señal puesta. Con MST, `red` es la del conector y
    /// `ultimo` dice si no queda otro flujo en el enlace.
    pub fn apagar(&mut self, p: &Pantalla, e: &Enchufe, red: Option<&mut mst::Red>, ultimo: bool) -> Result<(), Fallo> {
        if let Some(flujo) = &p.mst {
            return self.apagar_mst(p, e, flujo, red, ultimo);
        }
        self.quietar(p, e)?;
        self.quitar_planos(p);
        if let Some(n) = numero(p.trans) {
            audio::apagar(&self.mmio, n);
        }
        if p.senal == TipoSenal::Panel {
            panel::luz(&self.mmio, false);
        }
        if !self.plataforma.cambia_reloj(p.puerto) {
            return Ok(());
        }
        let dp = matches!(p.senal, TipoSenal::DisplayPort | TipoSenal::Panel);
        if dp {
            // Un monitor que ya no está no contesta: se apaga igual.
            let _ = e.con_aux(&self.mmio, enlace::dormir);
        }
        let m = &self.mmio;
        tiempos::apagar(m, p.trans)?;
        if p.dsc.is_some() {
            dsc::apagar(m, &self.chip, p.trans, p.tuberia);
            let _ = e.con_aux(m, |a| enlace::descomprimir(a, false));
        }
        if p.enlace.is_some_and(|l| dp2::es_uhbr(&l)) {
            // Soltar las ranuras; un monitor que ya no está no contesta.
            let _ = e.con_aux(m, |a| dp2::cargar_tabla(a, 0));
            salida::repartir_ranuras(m, &self.chip, p.puerto, p.trans, p.trans, false)?;
            salida::codificar_128b132b(m, &self.chip, p.trans, false);
        }
        paquetes::quitar(m, p.trans);
        salida::apagar_funcion(m, p.trans);
        if let Some(n) = numero(p.trans) {
            salida::elegir_reloj(m, &self.chip, n, None);
        }
        salida::apagar_buffer(m, &self.chip, p.puerto)?;
        if dp {
            salida::apagar_tp(m, &self.chip, p.puerto, p.trans);
        }
        self.plataforma.soltar_reloj(m, p.puerto);
        Ok(())
    }

    /// Saca un flujo de un enlace MST. Si el concentrador ya no está, lo de la
    /// gráfica se apaga igual.
    fn apagar_mst(&mut self, p: &Pantalla, e: &Enchufe, flujo: &FlujoMst, mut red: Option<&mut mst::Red>, ultimo: bool) -> Result<(), Fallo> {
        self.quitar_planos(p);
        if let Some(n) = numero(p.trans) {
            audio::apagar(&self.mmio, n);
        }
        let m = &self.mmio;
        tiempos::apagar(m, p.trans)?;
        if let Some(r) = red.as_deref_mut() {
            let _ = e.con_aux(m, |a| {
                let _ = r.reservar_camino(a, &flujo.camino, flujo.canal, 0, false);
                let _ = mst::repartir(a, flujo.canal, flujo.desde, 0);
            });
        }
        let soltadas = salida::repartir_ranuras(m, &self.chip, p.puerto, flujo.maestro, p.trans, false);
        if red.is_some() {
            let _ = e.con_aux(m, mst::esperar_cambio);
        }
        soltadas?;
        paquetes::quitar(m, p.trans);
        salida::apagar_funcion(m, p.trans);
        if let Some(n) = numero(p.trans) {
            salida::elegir_reloj(m, &self.chip, n, None);
        }
        if let Some(r) = red {
            let _ = e.con_aux(m, |a| r.energia(a, &flujo.camino, false));
        }
        if ultimo {
            let _ = e.con_aux(m, enlace::dormir);
            salida::apagar_buffer(m, &self.chip, p.puerto)?;
            salida::apagar_tp(m, &self.chip, p.puerto, flujo.maestro);
            self.plataforma.soltar_reloj(m, p.puerto);
        }
        Ok(())
    }

    /// Enciende un flujo de un enlace MST. El primero (el maestro) entrena el
    /// enlace al máximo; los demás usan `p.enlace`, que ya viene puesto.
    fn encender_mst(&mut self, p: &mut Pantalla, e: &Enchufe, red: &mut mst::Red) -> Result<(), Fallo> {
        let mut flujo = p.mst.clone().ok_or_else(|| Fallo::no_soportado("un flujo MST sin camino"))?;
        let sin_aux = || Fallo::no_soportado("MST en un puerto sin canal AUX");
        let (khz, bpp) = (p.modo.reloj_khz, bpp_16(p));
        e.con_aux(&self.mmio, |a| red.energia(a, &flujo.camino, true)).ok_or_else(sin_aux)??;
        if let Some(n) = numero(p.trans) {
            salida::elegir_reloj(&self.mmio, &self.chip, n, Some(p.puerto));
        }
        if flujo.maestro == p.trans {
            let (mmio, chip, plataforma, puerto, trans) = (&self.mmio, &self.chip, &mut *self.plataforma, p.puerto, p.trans);
            let entrenado = e
                .con_aux(mmio, |aux| -> Result<enlace::Enlace, Fallo> {
                    let capacidades = enlace::Capacidades::leer(aux, false)?;
                    let mut t = Enlazador { mmio, chip, plataforma, puerto, trans, mejorado: capacidades.mejorado, mst: true };
                    entrenar_al_maximo(aux, &mut t, &capacidades, bpp)
                })
                .ok_or_else(sin_aux)??;
            p.enlace = Some(entrenado);
        }
        let enlazado = p.enlace.ok_or_else(|| Fallo::no_soportado("un flujo MST sin enlace entrenado"))?;
        let pbn = mst::ancho(khz, bpp);
        let paso = 4 / enlazado.carriles.clamp(1, 4);
        let ranuras = mst::ranuras(pbn, &enlazado)
            .map(|r| r.next_multiple_of(paso))
            .filter(|r| u32::from(*r) + u32::from(flujo.desde) <= 64)
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("MST: {khz} kHz no caben en lo que queda del enlace de {} carriles a {} kHz", enlazado.carriles, enlazado.velocidad.simbolo_khz)))?;
        flujo.ranuras = ranuras;
        flujo.pbn = u16::try_from(u64::from(ranuras) * u64::from(enlazado.velocidad.simbolo_khz) * u64::from(enlazado.carriles) / 54_000).unwrap_or(u16::MAX);
        p.mst = Some(flujo.clone());
        e.con_aux(&self.mmio, |a| mst::repartir(a, flujo.canal, flujo.desde, flujo.ranuras)).ok_or_else(sin_aux)??;
        self.flujo_dp(p)?;
        self.planos(p)?;
        paquetes::poner(&self.mmio, &self.chip, p);
        salida::repartir_ranuras(&self.mmio, &self.chip, p.puerto, flujo.maestro, p.trans, true)?;
        e.con_aux(&self.mmio, |a| -> Result<(), Fallo> {
            mst::esperar_cambio(a)?;
            red.reservar_camino(a, &flujo.camino, flujo.canal, flujo.pbn, true)
        })
        .ok_or_else(sin_aux)??;
        tiempos::encender(&self.mmio, p.trans)
    }

    /// Enciende la salida de `p` desde apagada. Rellena su enlace.
    pub fn encender(&mut self, p: &mut Pantalla, e: &Enchufe, red: Option<&mut mst::Red>) -> Result<(), Fallo> {
        pozos::puerto(&self.mmio, &self.chip, p.puerto)?;
        pozos::tuberia(&self.mmio, &self.chip, p.tuberia)?;
        if !self.plataforma.cambia_reloj(p.puerto) {
            return Err(sin_reloj(p.puerto));
        }
        p.en_negro = false;
        p.autorrefresco = None;
        p.dsc = None;
        if p.mst.is_some() {
            let red = red.ok_or_else(|| Fallo::no_soportado("un flujo MST sin concentrador"))?;
            return self.encender_mst(p, e, red);
        }
        match p.senal {
            TipoSenal::Hdmi | TipoSenal::Dvi => self.encender_tmds(p, e),
            TipoSenal::DisplayPort | TipoSenal::Panel => self.encender_dp(p, e),
            _ => Err(Fallo::no_soportado("una señal analógica o virtual")),
        }
    }

    fn funcion(&self, p: &Pantalla, senal: Senalizacion, carriles: u8, reloj_khz: u32) {
        let pedido = PedidoFuncion {
            puerto: p.puerto,
            senal,
            h_positivo: p.modo.h_positivo,
            v_positivo: p.modo.v_positivo,
            carriles,
            reloj_khz,
            bits: p.bits,
            tuberia_edp: numero(p.trans).is_none().then_some(p.tuberia),
            maestro: p.mst.as_ref().and_then(|f| numero(f.maestro)),
        };
        salida::encender_funcion(&self.mmio, &self.chip, p.trans, &pedido);
    }

    fn encender_tmds(&mut self, p: &mut Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        let khz = reloj_tmds_khz(p);
        if p.senal == TipoSenal::Hdmi && khz > 340_000 {
            e.con_ddc(&self.mmio, |d| pantalla::ddc::aleatorizar(d, true, true)).ok_or_else(|| Fallo::no_soportado("HDMI sobre 340 MHz sin I²C con el monitor"))??;
        }
        self.plataforma.reloj_tmds(&self.mmio, p.puerto, khz)?;
        if let Some(n) = numero(p.trans) {
            salida::elegir_reloj(&self.mmio, &self.chip, n, Some(p.puerto));
        }
        tiempos::escribir(&self.mmio, p.trans, &p.modo);
        tiempos::origen(&self.mmio, p.tuberia, p.origen.0, p.origen.1);
        self.planos(p)?;
        self.plataforma.niveles_tmds(&self.mmio, p.puerto, khz)?;
        let senal = if p.senal == TipoSenal::Hdmi { Senalizacion::Hdmi } else { Senalizacion::Dvi };
        self.funcion(p, senal, 4, khz);
        paquetes::poner(&self.mmio, &self.chip, p);
        tiempos::encender(&self.mmio, p.trans)?;
        let girado = salida::puerto_girado(&self.mmio, p.puerto);
        self.plataforma.alimentar_carriles(&self.mmio, p.puerto, 4, girado)?;
        salida::encender_buffer(&self.mmio, &self.chip, p.puerto, 0, 4)
    }

    fn encender_dp(&mut self, p: &mut Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        let interno = p.senal == TipoSenal::Panel;
        if interno {
            panel::encender(&self.mmio)?;
        }
        if let Some(n) = numero(p.trans) {
            salida::elegir_reloj(&self.mmio, &self.chip, n, Some(p.puerto));
        }
        let (modo, bits, bpp, variable) = (p.modo, p.bits, bpp_16(p), p.variable.is_some());
        if !interno {
            self.hdmi_del_convertidor(p.puerto, e);
        }
        let (mmio, chip, plataforma, puerto, trans, tuberia) = (&self.mmio, &self.chip, &mut *self.plataforma, p.puerto, p.trans, p.tuberia);
        let propias = plataforma.velocidades_uhbr(puerto);
        let cdclk = pozos::reloj_pantalla_khz(mmio, chip);
        let (entrenado, compresion) = e
            .con_aux(mmio, |aux| -> Result<(enlace::Enlace, Option<dsc::Compresion>), Fallo> {
                let capacidades = enlace::Capacidades::leer(aux, interno)?;
                let mut t = Enlazador { mmio, chip, plataforma, puerto, trans, mejorado: capacidades.mejorado, mst: false };
                // Si no cabe tal cual, comprimido. Fuera del panel, DSC pide
                // corrección de errores.
                let limites = t.limites();
                let cabe = !enlace::candidatos(&capacidades, &limites, modo.reloj_khz, bpp, false).is_empty();
                // DisplayPort 2 antes que comprimir: lleva más sin tocar la
                // imagen. Si no entrena, queda 8b/10b.
                if !cabe && !interno {
                    let rapidas = dp2::velocidades(aux, propias)?;
                    let carriles = capacidades.carriles.min(limites.carriles);
                    if !dp2::candidatos(&rapidas, carriles, modo.reloj_khz, bpp).is_empty() {
                        t.mst = true;
                        match dp2::entrenar(aux, &mut t, &rapidas, carriles, modo.reloj_khz, bpp) {
                            Ok(e) => {
                                if capacidades.variable {
                                    enlace::variable(aux, variable)?;
                                }
                                return Ok((e, None));
                            }
                            Err(_) if dsc::hay(chip, trans, tuberia) && capacidades.fec => t.mst = false,
                            Err(f) => return Err(f),
                        }
                    }
                }
                let fec = !interno;
                let comprimible = !cabe && dsc::hay(chip, trans, tuberia) && (interno || capacidades.fec);
                let compresion = match capacidades.dsc {
                    Some(declara) if comprimible => {
                        let bpp_c = dsc::BPP_16
                            .into_iter()
                            .find(|&b| !enlace::candidatos(&capacidades, &limites, modo.reloj_khz, u32::from(b), fec).is_empty())
                            .ok_or_else(|| Fallo::no_soportado(&format!("{} kHz no caben en el enlace ni comprimidos", modo.reloj_khz)))?;
                        let c = dsc::planear(chip, &declara, modo.ancho, modo.alto, modo.reloj_khz, bits, bpp_c, cdclk)?;
                        enlace::descomprimir(aux, true)?;
                        Some(c)
                    }
                    _ => None,
                };
                let entrenado = match &compresion {
                    Some(c) => enlace::entrenar(aux, &mut t, &capacidades, modo.reloj_khz, u32::from(c.parametros.bpp_16), fec)?,
                    None => enlace::entrenar(aux, &mut t, &capacidades, modo.reloj_khz, bpp, false)?,
                };
                if capacidades.variable {
                    enlace::variable(aux, variable)?;
                }
                Ok((entrenado, compresion))
            })
            .ok_or_else(|| Fallo::no_soportado(&format!("DisplayPort en un puerto sin canal AUX ({})", p.puerto)))??;
        p.enlace = Some(entrenado);
        p.dsc = compresion;
        let uhbr = dp2::es_uhbr(&entrenado);
        if uhbr {
            let ranuras = dp2::ranuras(&entrenado, p.modo.reloj_khz, bpp_16(p)).min(64) as u8;
            e.con_aux(&self.mmio, |a| dp2::cargar_tabla(a, ranuras)).ok_or_else(|| Fallo::no_soportado("DisplayPort 2 sin canal AUX"))??;
            salida::codificar_128b132b(&self.mmio, &self.chip, p.trans, true);
            salida::frecuencia_de_video(&self.mmio, p.trans, p.modo.reloj_khz);
        }
        if entrenado.fec {
            salida::encender_fec(&self.mmio, &self.chip, p.puerto, p.trans);
        }
        self.flujo_dp(p)?;
        self.planos(p)?;
        paquetes::poner(&self.mmio, &self.chip, p);
        if let Some(c) = &p.dsc {
            paquetes::pps(&self.mmio, p.trans, pantalla::dsc::CABECERA_DP, &c.parametros.pps());
            dsc::encender(&self.mmio, &self.chip, p.trans, p.tuberia, c);
        }
        if uhbr {
            salida::repartir_ranuras(&self.mmio, &self.chip, p.puerto, p.trans, p.trans, true)?;
            e.con_aux(&self.mmio, mst::esperar_cambio).ok_or_else(|| Fallo::no_soportado("DisplayPort 2 sin canal AUX"))??;
        }
        tiempos::encender(&self.mmio, p.trans)?;
        if entrenado.fec {
            salida::esperar_fec(&self.mmio, &self.chip, p.puerto, p.trans)?;
        }
        self.variar(p);
        if interno {
            tiempos::esperar_cuadro(&self.mmio, p.tuberia)?;
            panel::luz(&self.mmio, true);
        }
        Ok(())
    }

    /// Si lo enchufado es un convertidor a HDMI 2.1, su enlace HDMI se levanta
    /// en FRL (o en TMDS si no se puede): de él depende lo que el monitor
    /// recibe, no del enlace DisplayPort.
    fn hdmi_del_convertidor(&self, puerto: u8, e: &Enchufe) {
        let Some(Ok(convertidor)) = e.con_aux(&self.mmio, pcon::maximo) else { return };
        if convertidor == 0 {
            return;
        }
        let monitor = e
            .con_ddc(&self.mmio, |d| pantalla::ddc::leer_edid(d))
            .and_then(Result::ok)
            .and_then(|b| edid::Edid::leer(&b).ok().and_then(|m| m.cta.hdmi_forum.map(|f| f.frl)))
            .unwrap_or(0);
        let resultado = e.con_aux(&self.mmio, |a| {
            let r = pcon::entrenar(a, convertidor, monitor);
            if !matches!(r, Ok(Some(_))) {
                let _ = pcon::tmds(a);
            }
            r
        });
        match resultado {
            Some(Ok(Some(g))) => nv::println!("video: puerto {puerto}: HDMI 2.1 del convertidor a {g} Gb/s (FRL)"),
            Some(Err(f)) => nv::eprintln!("video: puerto {puerto}: HDMI del convertidor en TMDS: {f}"),
            _ => {}
        }
    }

    fn variar(&self, p: &Pantalla) {
        if let Some(limites) = p.variable {
            vrr::encender(&self.mmio, &self.chip, p.trans, &p.modo, limites);
        }
    }

    /// Los tiempos y el M/N sobre un enlace ya entrenado.
    fn flujo_dp(&mut self, p: &Pantalla) -> Result<(), Fallo> {
        let enlace = p.enlace.ok_or_else(|| Fallo::no_soportado("cambiar el modo sin saber cómo quedó entrenado el enlace"))?;
        if !dp2::alcanza(&enlace, p.modo.reloj_khz, bpp_cable(p)) {
            return Err(Fallo::no_soportado(&format!("{} kHz en un enlace de {} carriles a {} kHz", p.modo.reloj_khz, enlace.carriles, enlace.velocidad.simbolo_khz)));
        }
        let (senal, ranuras) = match &p.mst {
            Some(f) => (Senalizacion::DisplayPortMst, f.ranuras),
            None if dp2::es_uhbr(&enlace) => (Senalizacion::DisplayPortUhbr, ranuras_de(p, &enlace)),
            None => (Senalizacion::DisplayPort, 64),
        };
        salida::escribir_mn(&self.mmio, p.trans, &enlace, p.modo.reloj_khz, bpp_cable(p), p.bits, paquetes::gama_amplia(p.colorimetria), ranuras)?;
        tiempos::escribir(&self.mmio, p.trans, &p.modo);
        tiempos::origen(&self.mmio, p.tuberia, p.origen.0, p.origen.1);
        self.funcion(p, senal, enlace.carriles, p.modo.reloj_khz);
        Ok(())
    }

    /// Lo que cambia sin tocar el enlace ni los tiempos: color y frecuencia
    /// variable.
    fn retocar(&mut self, de: &Pantalla, a: &Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        let dp = matches!(a.senal, TipoSenal::DisplayPort | TipoSenal::Panel);
        if !de.mismo_color(a) {
            if dp && let Some(enlace) = a.enlace {
                let ranuras = ranuras_de(a, &enlace);
                salida::escribir_mn(&self.mmio, a.trans, &enlace, a.modo.reloj_khz, bpp_cable(a), a.bits, paquetes::gama_amplia(a.colorimetria), ranuras)?;
            }
            paquetes::poner(&self.mmio, &self.chip, a);
        }
        if de.variable != a.variable && dp {
            if de.variable.is_some() {
                vrr::apagar(&self.mmio, &self.chip, de.trans, &de.modo)?;
            }
            if let Some(r) = e.con_aux(&self.mmio, |x| enlace::variable(x, a.variable.is_some())) {
                r?;
            }
            self.variar(a);
        }
        Ok(())
    }

    /// Lleva una pantalla encendida de `de` a `a` en el mismo puerto y tubería.
    pub fn cambiar(&mut self, de: &Pantalla, a: &mut Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        if de.mismo_cable(a) {
            tiempos::origen(&self.mmio, a.tuberia, a.origen.0, a.origen.1);
            // El monitor puede haber vuelto de dormir o de soltar el enlace.
            if a.mst.is_none()
                && let (false, Some(enlace)) = (a.en_negro, a.enlace)
                && e.con_aux(&self.mmio, |x| dp2::sano(x, &enlace)).is_some_and(|r| r.is_err())
                && self.plataforma.cambia_reloj(a.puerto)
            {
                self.apagar(de, e, None, true)?;
                return self.encender(a, e, None);
            }
            self.planos(a)?;
            self.retocar(de, a, e)?;
            if a.senal == TipoSenal::Panel && de.en_negro != a.en_negro {
                panel::luz(&self.mmio, !a.en_negro);
            }
            return Ok(());
        }
        let bpp = bpp_16(a);
        match a.senal {
            // El enlace se conserva: solo cambia lo que viaja por él.
            // Con DisplayPort 2 cambiar de modo es cambiar las ranuras: entero.
            TipoSenal::DisplayPort | TipoSenal::Panel if de.dsc.is_none() && a.enlace.is_some_and(|l| !dp2::es_uhbr(&l) && l.alcanza(a.modo.reloj_khz, bpp)) => {
                self.quietar(de, e)?;
                a.autorrefresco = None;
                self.quitar_planos(de);
                tiempos::apagar(&self.mmio, de.trans)?;
                salida::apagar_funcion(&self.mmio, de.trans);
                self.flujo_dp(a)?;
                self.planos(a)?;
                paquetes::poner(&self.mmio, &self.chip, a);
                tiempos::encender(&self.mmio, a.trans)?;
                if let Some(r) = e.con_aux(&self.mmio, |x| enlace::variable(x, a.variable.is_some())) {
                    r?;
                }
                self.variar(a);
                Ok(())
            }
            _ => {
                if !self.plataforma.cambia_reloj(a.puerto) {
                    return Err(sin_reloj(a.puerto));
                }
                self.apagar(de, e, None, true)?;
                self.encender(a, e, None)
            }
        }
    }
}

/// Si el monitor declara HDMI (lleva paquetes y sonido) o es DVI.
pub fn es_hdmi(monitor: &[u8]) -> bool {
    edid::Edid::leer(monitor).is_ok_and(|e| e.es_hdmi())
}

/// El enlace con más ancho que entrene: con MST se reparte entre varios.
fn entrenar_al_maximo(aux: &mut dyn pantalla::canal_aux::Aux, t: &mut Enlazador<'_>, c: &enlace::Capacidades, bpp: u32) -> Result<enlace::Enlace, Fallo> {
    let limites = t.limites();
    let mut todos = enlace::candidatos(c, &limites, 0, bpp, false);
    todos.sort_by_key(|x| core::cmp::Reverse(x.capacidad_kbps()));
    let mut ultimo = Fallo::no_soportado("MST: el puerto y el concentrador no tienen un enlace en común");
    for x in todos {
        let pixel = u32::try_from(x.capacidad_kbps() * 16 / u64::from(bpp.max(1))).unwrap_or(u32::MAX);
        match enlace::entrenar(aux, t, c, pixel, bpp, false) {
            Ok(e) => return Ok(e),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}
