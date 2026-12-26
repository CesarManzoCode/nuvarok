//! Las secuencias que llevan una salida de un estado a otro: encenderla,
//! cambiar su modo, poner sus planos y apagarla.

use alloc::boxed::Box;
use alloc::format;

use controlador::fallo::Fallo;
use controlador::familias::video::{EnPantalla, TipoSenal};
use pantalla::{edid, enlace, infoframe};

use crate::chip::Chip;
use crate::enchufe::Enchufe;
use crate::estado::Pantalla;
use crate::marcas::{self, Pedido, Trozo};
use crate::mmio::Mmio;
use crate::plataforma::{Plataforma, sin_reloj};
use crate::salida::{self, Enlazador, PedidoFuncion, Senalizacion};
use crate::{audio, panel, planos, pozos, tiempos};

/// 24 bits por píxel en dieciseisavos.
const BPP_16: u32 = 24 * 16;

// Los paquetes que van con la imagen HDMI.
const DIP_CTL: u32 = 0x200;
const DIP_AVI: u32 = 0x220;
const DIP_CON_AVI: u32 = 1 << 12;

pub struct Hw {
    pub mmio: Mmio,
    pub chip: Chip,
    pub plataforma: Box<dyn Plataforma>,
    /// Latencia de memoria del nivel 0, en us.
    pub latencia: u32,
    sagv_quitado: bool,
}

/// El número del transcodificador (A = 0); `None` es el de eDP.
pub fn numero(trans: u32) -> Option<u8> {
    (trans != tiempos::TRANS_EDP).then(|| ((trans - tiempos::TRANS_A) >> 12) as u8)
}

impl Hw {
    pub fn nuevo(mmio: Mmio, chip: Chip, plataforma: Box<dyn Plataforma>) -> Hw {
        Hw { mmio, chip, plataforma, latencia: 0, sagv_quitado: false }
    }

    fn latencia_us(&mut self) -> Result<u32, Fallo> {
        if self.latencia == 0 {
            self.latencia = marcas::latencia(&self.mmio, &self.chip)?;
        }
        Ok(self.latencia)
    }

    /// Las marcas que piden los planos de `p`.
    fn pedido(&mut self, p: &Pantalla) -> Result<Pedido, Fallo> {
        let l = self.latencia_us()?;
        let chip = self.chip;
        let de = |ancho: u32, cpp: u32| marcas::calcular(&chip, l, ancho, cpp, p.modo.h_total, p.modo.reloj_khz);
        let plano = |x: Option<crate::estado::PlanoPuesto>| x.map(|x| de(x.plano.ancho, x.plano.formato.bytes())).transpose();
        Ok(Pedido { primario: plano(p.primario)?, superpuesto: plano(p.superpuesto)?, cursor: p.puntero.map(|c| de(c.lado, 4)).transpose()? })
    }

    /// Que los planos de `p` entran en su parte del búfer de pantalla, sin tocar nada.
    pub fn caben(&mut self, p: &Pantalla) -> Result<(), Fallo> {
        let pedido = self.pedido(p)?;
        marcas::repartir(p.parte, &pedido).map(|_| ())
    }

    /// Pone los planos, el puntero, la gama y el escalador de `p`. Entran juntos
    /// en el próximo blanqueo.
    pub fn planos(&mut self, p: &Pantalla) -> Result<(), Fallo> {
        let pedido = self.pedido(p)?;
        if !self.sagv_quitado {
            marcas::quitar_sagv(&self.mmio, &self.chip)?;
            self.sagv_quitado = true;
        }
        let (m, t) = (&self.mmio, p.tuberia);
        for porcion in porciones(&self.chip, p.parte) {
            marcas::encender_porcion(m, porcion)?;
        }
        marcas::programar(m, t, p.parte, &pedido)?;
        planos::gama(m, &self.chip, t, p.gama.as_ref())?;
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
            match puesto {
                Some(x) if !p.en_negro => planos::escribir(m, &self.chip, t, n, &x.plano)?,
                _ => planos::apagar(m, t, n),
            }
        }
        Ok(())
    }

    fn quitar_planos(&self, p: &Pantalla) {
        planos::quitar_cursor(&self.mmio, p.tuberia);
        planos::apagar(&self.mmio, p.tuberia, 0);
        planos::apagar(&self.mmio, p.tuberia, 1);
        // Con la tubería parada no hay blanqueo que esperar.
        let _ = tiempos::esperar_cuadro(&self.mmio, p.tuberia);
    }

    /// Deja la pantalla sin imagen. Un puerto que no se sabe volver a arrancar
    /// queda en negro con su señal puesta.
    pub fn apagar(&mut self, p: &Pantalla, e: &Enchufe) -> Result<(), Fallo> {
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

    /// Enciende la salida de `p` desde apagada. Rellena su enlace.
    pub fn encender(&mut self, p: &mut Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        pozos::puerto(&self.mmio, &self.chip, p.puerto)?;
        pozos::tuberia(&self.mmio, &self.chip, p.tuberia)?;
        if !self.plataforma.cambia_reloj(p.puerto) {
            return Err(sin_reloj(p.puerto));
        }
        p.en_negro = false;
        match p.senal {
            TipoSenal::Hdmi | TipoSenal::Dvi => self.encender_tmds(p, e),
            TipoSenal::DisplayPort | TipoSenal::Panel => self.encender_dp(p, e),
            _ => Err(Fallo::no_soportado("una señal analógica o virtual")),
        }
    }

    fn funcion(&self, p: &Pantalla, senal: Senalizacion, carriles: u8) {
        let pedido = PedidoFuncion {
            puerto: p.puerto,
            senal,
            h_positivo: p.modo.h_positivo,
            v_positivo: p.modo.v_positivo,
            carriles,
            reloj_khz: p.modo.reloj_khz,
            tuberia_edp: numero(p.trans).is_none().then_some(p.tuberia),
        };
        salida::encender_funcion(&self.mmio, &self.chip, p.trans, &pedido);
    }

    fn encender_tmds(&mut self, p: &mut Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        let khz = p.modo.reloj_khz;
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
        self.funcion(p, senal, 4);
        tiempos::encender(&self.mmio, p.trans)?;
        let girado = salida::puerto_girado(&self.mmio, p.puerto);
        self.plataforma.alimentar_carriles(&self.mmio, p.puerto, 4, girado);
        salida::encender_buffer(&self.mmio, &self.chip, p.puerto, 0, 4)?;
        if p.senal == TipoSenal::Hdmi {
            self.avi(p);
        }
        Ok(())
    }

    /// El paquete AVI: sin él, un monitor HDMI no sabe qué le llega.
    fn avi(&self, p: &Pantalla) {
        let paquete = infoframe::avi(&p.modo, None);
        // En el registro va un hueco (el ECC) entre la cabecera y la suma.
        let mut datos = [0u8; 32];
        datos[..3].copy_from_slice(&paquete[..3]);
        datos[4..].copy_from_slice(&paquete[3..31]);
        let (octetos, _) = datos.as_chunks::<4>();
        for (i, c) in octetos.iter().enumerate() {
            self.mmio.escribir(p.trans + DIP_AVI + i as u32 * 4, u32::from_le_bytes(*c));
        }
        self.mmio.cambiar(p.trans + DIP_CTL, 0, DIP_CON_AVI);
    }

    fn encender_dp(&mut self, p: &mut Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        let interno = p.senal == TipoSenal::Panel;
        if interno {
            panel::encender(&self.mmio)?;
        }
        if let Some(n) = numero(p.trans) {
            salida::elegir_reloj(&self.mmio, &self.chip, n, Some(p.puerto));
        }
        let (mmio, chip, plataforma, puerto, trans) = (&self.mmio, &self.chip, &mut *self.plataforma, p.puerto, p.trans);
        let khz = p.modo.reloj_khz;
        let entrenado = e
            .con_aux(mmio, |aux| -> Result<enlace::Enlace, Fallo> {
                let capacidades = enlace::Capacidades::leer(aux, interno)?;
                let mut t = Enlazador { mmio, chip, plataforma, puerto, trans, mejorado: capacidades.mejorado };
                enlace::entrenar(aux, &mut t, &capacidades, khz, BPP_16, false)
            })
            .ok_or_else(|| Fallo::no_soportado(&format!("DisplayPort en un puerto sin canal AUX ({})", p.puerto)))??;
        p.enlace = Some(entrenado);
        self.flujo_dp(p)?;
        self.planos(p)?;
        tiempos::encender(&self.mmio, p.trans)?;
        if interno {
            tiempos::esperar_cuadro(&self.mmio, p.tuberia)?;
            panel::luz(&self.mmio, true);
        }
        Ok(())
    }

    /// Los tiempos y el M/N sobre un enlace ya entrenado.
    fn flujo_dp(&mut self, p: &Pantalla) -> Result<(), Fallo> {
        let enlace = p.enlace.ok_or_else(|| Fallo::no_soportado("cambiar el modo sin saber cómo quedó entrenado el enlace"))?;
        if !enlace.alcanza(p.modo.reloj_khz, BPP_16) {
            return Err(Fallo::no_soportado(&format!("{} kHz en un enlace de {} carriles a {} kHz", p.modo.reloj_khz, enlace.carriles, enlace.velocidad.simbolo_khz)));
        }
        salida::escribir_mn(&self.mmio, p.trans, &enlace, p.modo.reloj_khz)?;
        tiempos::escribir(&self.mmio, p.trans, &p.modo);
        tiempos::origen(&self.mmio, p.tuberia, p.origen.0, p.origen.1);
        self.funcion(p, Senalizacion::DisplayPort, enlace.carriles);
        Ok(())
    }

    /// Lleva una pantalla encendida de `de` a `a` en el mismo puerto y tubería.
    pub fn cambiar(&mut self, de: &Pantalla, a: &mut Pantalla, e: &Enchufe) -> Result<(), Fallo> {
        if de.mismo_cable(a) {
            tiempos::origen(&self.mmio, a.tuberia, a.origen.0, a.origen.1);
            // El monitor puede haber vuelto de dormir o de soltar el enlace.
            if let (false, Some(enlace)) = (a.en_negro, a.enlace)
                && e.con_aux(&self.mmio, |x| enlace::sano(x, &enlace)).is_some_and(|r| r.is_err())
                && self.plataforma.cambia_reloj(a.puerto)
            {
                self.apagar(de, e)?;
                return self.encender(a, e);
            }
            self.planos(a)?;
            if a.senal == TipoSenal::Panel && de.en_negro != a.en_negro {
                panel::luz(&self.mmio, !a.en_negro);
            }
            return Ok(());
        }
        match a.senal {
            // El enlace se conserva: solo cambia lo que viaja por él.
            TipoSenal::DisplayPort | TipoSenal::Panel if a.enlace.is_some_and(|l| l.alcanza(a.modo.reloj_khz, BPP_16)) => {
                self.quitar_planos(de);
                tiempos::apagar(&self.mmio, de.trans)?;
                salida::apagar_funcion(&self.mmio, de.trans);
                self.flujo_dp(a)?;
                self.planos(a)?;
                tiempos::encender(&self.mmio, a.trans)
            }
            _ => {
                if !self.plataforma.cambia_reloj(a.puerto) {
                    return Err(sin_reloj(a.puerto));
                }
                self.apagar(de, e)?;
                self.encender(a, e)
            }
        }
    }
}

/// Las porciones del DBuf que toca `parte`.
fn porciones(chip: &Chip, parte: Trozo) -> impl Iterator<Item = usize> {
    let tam = match chip.bloques_dbuf() {
        4096 | 2048 => 1024,
        total => total,
    };
    let (desde, hasta) = (parte.desde / tam, parte.hasta.saturating_sub(1) / tam);
    (desde..=hasta).map(|x| x as usize)
}

/// Si el monitor declara HDMI (lleva paquetes y sonido) o es DVI.
pub fn es_hdmi(monitor: &[u8]) -> bool {
    edid::Edid::leer(monitor).is_ok_and(|e| e.es_hdmi())
}
