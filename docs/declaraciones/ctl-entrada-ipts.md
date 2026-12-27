---
id: ctl-entrada-ipts
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/ipts
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-ipts

Módulo de la familia `entrada` ([entrada](entrada.md)): la pantalla táctil que
sirve el motor de gestión de Intel (IPTS), generaciones 6 a 11, por las funciones
HECI dedicadas al táctil. Investigación:
[I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- `mei.rs`: lo justo de HECI (reinicio, versión 2.2, enumeración, una conexión,
  créditos y mensajes partidos).
- `sensor.rs`: datos del aparato, búferes compartidos, modo por aviso o por
  timbre, devolución de cada búfer y parada en orden.
- `transporte.rs`: sale como HID. La interfaz 1 no da descriptor ni envuelve los
  mapas: se le pone uno y se envuelven. Los mapas los procesa [hid](hid.md).
- Si el motor corta o algo falla, se vuelve a empezar y se dice.

## Dónde tener más cuidado
- El motor escribe en la memoria que se le da y dice los tamaños: se acotan antes
  de reservar y de copiar.

## Lo que falta
- Con interfaz 2 o posterior se consulta el timbre (5 ms con dedos, 200 ms en
  reposo): el motor no avisa de cada búfer.
- No se conecta el canal de parámetros del aparato (política de energía).

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
