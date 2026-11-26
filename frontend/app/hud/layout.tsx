// Transparent dès le premier rendu (export statique) : pas de flash sombre plein écran au lancement.
export default function HudLayout({ children }: { children: React.ReactNode }) {
  return (
    <>
      <style>{"html,body{background:transparent!important;overflow:hidden}"}</style>
      {children}
    </>
  );
}
