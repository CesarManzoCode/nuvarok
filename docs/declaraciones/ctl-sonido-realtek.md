---
id: ctl-sonido-realtek
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/realtek
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-realtek

Módulo de la familia `sonido` para los códecs Realtek (fabricante `10ec`, y el
`19e5:8326` de Huawei, igual a un ALC256). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
- Elige el arreglo del equipo por subsistema en la tabla de su parte de la
  familia; sin él, en los ALC269 y parientes, por fabricante del equipo y
  configuración de sus pines.
- **El ALC887 y el ALC897 (`10ec:0887`, `10ec:0897`) sin arreglo del equipo van
  por el genérico sin nada encima.** La máquina de César lleva un ALC897 con
  subsistema `1043:87fb`, que no está en ninguna tabla: su camino no cambia.
- Coeficientes de arranque por grupo de chip, quitado del chasquido de los
  audífonos al armar y al reanudar, EAPD de los pines con amplificador y apagado
  sin chasquido al dormir.
- Conector combinado: al enchufar averigua si la diadema es CTIA u OMTP (o son
  audífonos sin micrófono) y arma el conector; al sacarla lo devuelve.
- LED de silencio y de micrófono según los rasgos del modelo.

## Se toca libremente
Los textos, los plazos y las tablas (secuencias, modelos); cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.
Las tablas `modelos.rs` salen de un programa: no se editan a mano.
- Un coeficiente mal puesto puede dejar mudo un altavoz o meter ruido.

### Lo que falta
- De las correcciones que no son datos: el LED de micrófono silenciado por
  captura, los equipos que no admiten apagar los pines, las teclas y LED que
  maneja el firmware de ThinkPad, el límite de refuerzo del micrófono interno,
  quitar la mezcla de monitoreo, el micrófono digital invertido y unas 60
  correcciones de equipos sueltos.
- Los equipos de la tabla fuente que solo traen correcciones de esas quedan sin
  arreglo (la cuenta está al principio de `modelos.rs`).

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
