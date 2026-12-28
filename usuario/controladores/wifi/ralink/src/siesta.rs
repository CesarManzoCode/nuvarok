//! El sueño del chip entre balizas. Avisar al punto con nulas lo hace el
//! servicio; aquí la radio se duerme mientras el punto cree dormida a la
//! estación y sus balizas dicen que no le guarda nada.

use biblioteca::interfaz::{modo_espera, senales};
use biblioteca::manija::Temporizador;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::wifi::Ahorro;
use controlador::{Avisos, Fallo};

/// El aviso del reloj que despierta los chips que no lo hacen solos.
pub const AVISO_SIESTA: u32 = 4;
/// Lo que se despiertan antes de la baliza esos chips (ms).
const ANTICIPO_MS: u64 = 15;

/// Qué hacer con el chip al llegar una baliza del punto.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Toca {
    Nada,
    /// Dormir hasta la que hace este número, contando desde la que llegó.
    Dormir(u8),
    /// El punto guarda algo: la radio entera.
    Despertar,
}

pub struct Siesta {
    reloj: Temporizador,
    avisos: Avisos,
    /// Ya se espera el aviso del reloj.
    observando: bool,
    activo: bool,
    /// De cuántos DTIM en cuántos se escucha.
    cada: u8,
    /// El punto cree que la estación duerme.
    avisado: bool,
    dormido: bool,
    /// Cuándo hay que despertar el chip (ns).
    plazo: Option<i64>,
}

impl Siesta {
    pub fn nueva(avisos: &Avisos) -> Result<Siesta, Fallo> {
        Ok(Siesta {
            reloj: Temporizador::crear().map_err(|e| Fallo::sistema("crear el temporizador", e))?,
            avisos: avisos.duplicar()?,
            observando: false,
            activo: false,
            cada: 1,
            avisado: false,
            dormido: false,
            plazo: None,
        })
    }

    pub fn configurar(&mut self, a: &Ahorro) {
        self.activo = a.activo;
        self.cada = a.dormir_dtims.max(1);
    }

    /// Se dejó el punto, o la radio se apaga.
    pub fn olvidar(&mut self) {
        (self.avisado, self.dormido, self.plazo) = (false, false, None);
    }

    pub fn dormido(&self) -> bool {
        self.dormido
    }

    /// Sale una trama: en las de datos, el bit de ahorro dice cómo cree el punto
    /// a la estación.
    pub fn envia(&mut self, trama: &[u8]) {
        if let [f, m, ..] = trama
            && f & 0x0c == 0x08
        {
            self.avisado = m & 0x10 != 0;
        }
    }

    /// Llegó una baliza del punto al que la estación está asociada como `aid`.
    pub fn baliza(&mut self, trama: &[u8], aid: u16) -> Toca {
        let no = if self.dormido { Toca::Despertar } else { Toca::Nada };
        if !self.activo || !self.avisado || aid == 0 {
            return no;
        }
        let Some([cuenta, periodo, control, mapa @ ..]) = tim(trama) else { return no };
        // Las de grupo salen tras la baliza con la cuenta en cero.
        if control & 1 != 0 {
            return Toca::Despertar;
        }
        // El mapa empieza en el octeto que dice el control.
        let octeto = usize::from(aid / 8);
        if let Some(i) = octeto.checked_sub(usize::from(control & 0xfe))
            && mapa.get(i).is_some_and(|b| b & 1 << (aid % 8) != 0)
        {
            return Toca::Despertar;
        }
        let periodo = u16::from((*periodo).max(1));
        let primero = if *cuenta == 0 { periodo } else { u16::from(*cuenta) };
        let n = primero.saturating_add(u16::from(self.cada - 1).saturating_mul(periodo));
        Toca::Dormir(n.min(127) as u8)
    }

    /// El chip quedó dormido. Con `solo` no hace falta despertarlo; si no, a
    /// tiempo para la baliza, que está `balizas` intervalos de `intervalo` TU
    /// más adelante.
    pub fn duerme(&mut self, balizas: u8, intervalo: u16, solo: bool) {
        self.dormido = true;
        self.plazo = None;
        if solo {
            return;
        }
        let ms = (u64::from(balizas) * u64::from(intervalo) * 1024 / 1000).saturating_sub(ANTICIPO_MS).max(1);
        let cuando = Instante::ahora().mas(Duracion::desde_ms(ms)).plazo();
        self.plazo = Some(cuando);
        // Sin el aviso queda la revisión de cada segundo.
        if self.reloj.armar(cuando, 1_000_000).is_ok() && !self.observando {
            self.observando = self.avisos.observar(AVISO_SIESTA, self.reloj.manija(), senales::VENCIDO, modo_espera::UNA_VEZ).is_ok();
        }
    }

    /// Llegó el aviso del reloj, o la revisión: si toca despertar el chip.
    pub fn vencida(&mut self, del_reloj: bool) -> bool {
        if del_reloj {
            self.observando = false;
        }
        self.dormido && self.plazo.is_some_and(|p| biblioteca::tiempo::monotonico() >= p.saturating_sub(2_000_000))
    }

    /// `true`: el chip dormía y ahora hay que despertarlo.
    pub fn despertar(&mut self) -> bool {
        self.plazo = None;
        core::mem::take(&mut self.dormido)
    }
}

/// El cuerpo del elemento TIM de una baliza.
fn tim(trama: &[u8]) -> Option<&[u8]> {
    // Cabecera, hora, intervalo y capacidades.
    let mut resto = trama.get(36..)?;
    while let [id, largo, cola @ ..] = resto {
        let cuerpo = cola.get(..usize::from(*largo))?;
        if *id == 5 {
            return Some(cuerpo);
        }
        resto = cola.get(usize::from(*largo)..)?;
    }
    None
}
