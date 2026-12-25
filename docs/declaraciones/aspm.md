---
id: aspm
tipo: declaracion
capa: base
codigo: nucleo/src/aparatos/aspm.rs
depende_de: [aparatos, comun, sinc, registro, llamadas, energia]
decisiones: [D-009, D-011, D-021, D-029, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/aparatos/aspm.rs#aplicar_enlace
    huella: ""
    motivo: "El orden lo pide PCIe: ASPM se apaga primero en el componente de abajo y después en el puerto; los subestados L1 se programan con L1 apagado (T_POWER_ON y Common_Mode_Restore_Time antes que el umbral de LTR, y el umbral antes de encender); ASPM se enciende primero en el puerto y después abajo. Otro orden puede dejar un enlace caído y su aparato fuera del bus."
---

# aspm

Ahorro de energía de los enlaces PCIe (ASPM: L0s, L1, L1.1 y L1.2). El
núcleo lee los dos extremos de cada enlace y aplica una de cuatro políticas;
la elección es del usuario, por el servicio
[politica-energia](politica-energia.md) (clave `ASPM`). Lo no elegido se
comporta como un Linux normal ([D-009](../decisiones/D-009.md)): los enlaces
quedan como los dejó el firmware y el servicio no pide nada. Investigación:
[I-024](../investigacion/externa/I-024.md).

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md), con principios de los
grandes y sin su código ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)); es reparto de aparatos de la base
([D-021](../decisiones/D-021.md)) y la interfaz no es de Linux
([D-031](../decisiones/D-031.md)). Lo que no queda como se pidió se registra
con el enlace y los valores ([D-035](../decisiones/D-035.md)).

### Orden de uso
- `aparatos::iniciar` llama a `aspm::iniciar(&lista)` después de enumerar y
  antes de los grupos de aislamiento: guarda el control de enlace (y el de
  los subestados L1) de cada función tal como lo dejó el firmware, antes de
  que nadie toque nada.
- `aplicar(politica, &mut Vec<EnlaceAspm>) -> Result<(cantidad, distinto),
  Error>`: la llamada `EnergiaAspm` (252, recurso con la parte `Energia`).
- `reaplicar()`: vuelve a aplicar la última política pedida (para después
  de restaurar una imagen de hibernación; declaración
  [hibernacion](hibernacion.md)).

### Enlaces
Un enlace es un puerto de bajada (puerto raíz, puerto de bajada de un
conmutador o puente PCI→PCIe) y todas las funciones cuyo padre es ese
puerto. Por cada uno, `EnlaceAspm`: puerto, aparato de abajo, funciones,
`admitidos` (lo que admiten los dos extremos), `permitidos` (además pasa las
comprobaciones), `firmware` (lo del arranque), `activos` (leídos del
hardware ahora), `motivos`, latencias de salida y lo aceptable de los puntos
finales.

### Reglas
- Solo se enciende lo que los dos extremos admiten (Link Capabilities).
- L0s solo si su latencia de salida (la mayor de los dos extremos) cabe en
  lo aceptable de cada punto final de abajo (Device Capabilities); L1 igual,
  sumando 1 µs por cada conmutador entre el enlace y el punto final.
- Un extremo anterior a PCIe 1.1 (sin Role-Based Error Reporting) no se toca.
- L1.1 y L1.2 solo en `AHORRO_MAXIMO`, con la capacidad L1 PM Substates en
  los dos extremos; L1.2 además con LTR encendido en los dos. Se programan
  T_POWER_ON y Common_Mode_Restore_Time con lo mayor de los dos extremos y
  el umbral de LTR con 2 + 4 + Common_Mode_Restore_Time + T_POWER_ON µs. Los
  subestados de PCI-PM no se tocan.
- Todas las funciones del componente de abajo reciben el mismo valor.
- No se cambia el reloj común ni se reentrena ningún enlace.

### Políticas (`politica_aspm`)
`FIRMWARE` (0) repone exactamente lo guardado al arrancar; `RENDIMIENTO`
(1) apaga todo; `AHORRO` (2) enciende L0s y L1 permitidos; `AHORRO_MAXIMO`
(3) además L1.1 y L1.2 permitidos; `CONSULTAR` (`u32::MAX`) solo lee. Otra
da `ArgumentoInvalido`. Si después de aplicar un enlace quedó distinto de
lo pedido, la llamada sigue con los demás, registra el enlace y devuelve
`Hardware`.

## Se toca libremente
Los mensajes del registro.

## No tocar sin revisar
- `aplicar_enlace`: ver el motivo arriba.

## Dónde tener más cuidado
- La copia del firmware se toma una sola vez: si otra pieza cambia el
  control de enlace antes de `aspm::iniciar`, `FIRMWARE` repondría eso.
- Un aparato entregado a un manejador de modo usuario puede cambiar su
  propio control de enlace (su espacio de configuración no se filtra aquí);
  `activos` lo muestra.
- Tras una suspensión a RAM el firmware puede reponer sus valores: hoy
  `reaplicar` solo se llama tras restaurar una imagen de hibernación.
- De lo que aparece después del arranque se guarda cómo lo dejó el núcleo al
  repartirle recursos (`agregar_tardias`, con ASPM apagado): a eso lo vuelve
  `FIRMWARE`. Su enlace recibe la última política pedida.

## Pruebas
`inicio`, sección «energía: enlaces PCIe (ASPM) e hibernación (sin
hibernar)»:
- Consultar: lista cada enlace con todo lo leído; lo permitido es parte de
  lo admitido y el firmware no tiene encendido algo no admitido.
- Aplicar `RENDIMIENTO` y `AHORRO`: cada enlace tocable queda con lo pedido;
  después de cada una, `FIRMWARE` deja todos los enlaces como al empezar.
- Rechazos: la política 77 (`ArgumentoInvalido`) y un recurso sin la parte
  `Energia` (`SinDerechos`).
- La prueba de claves de `politica-energia` fija `ASPM` en rendimiento y la
  vuelve a firmware.

Fecha de esta declaración: 2026-12-20.
